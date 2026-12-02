# Texture streaming, next batch: virtual texture ids, BC5 normals, per-group anisotropy, predicted demand, tiled residency

Status: design, written 2026-12-02, read-only research (nothing built, no build or test run: four engineers were editing
`materials`, `meshes`, `voxel`, `helio_component` and `psgc` at the time). Follows `.agents/TEXTURE_STREAMING_PLAN.md` and
`.agents/TEXTURE_STREAMING_FOLLOWUP_PLAN.md` ("Decisions confirmed by the user (2026-12-02)"), which confirmed the five items
below. This file is what an engineer implements a phase from. Rendering work: every phase loads the `helio-architecture`
skill (`crates/renderer/helio/.agents/skills/helio-architecture/SKILL.md`) and ends its report with Design, AAA comparison,
Deleted, Verified.

Marks used: **(V)** verified by reading the code named; **(U)** not verified, with what would verify it.

## 0. What was read, and what the code looks like today

Line numbers for `texture_assets.rs` are from `git show HEAD:crates/core/helio_component/src/texture_assets.rs`:
**the working-tree copy has a repeated block** (the declarations from about line 85 to 700 appear again from about 713, so
`texture_source`, `LoadedTexture::load` and the like exist twice). It is another engineer's edit in progress (it will not
compile as it stands); do not build on the working copy until that is fixed. (V: `grep` of the declarations, `git diff --stat`.)

### The path of one texture today (V)

1. A component asks `helio_component::texture_assets::texture_slot` / `resident_slot*` (HEAD 783, 1512, 1538) for an image
   at a `TextureUse`. `resident_slot_at` (HEAD 960) builds a `TextureRequest` (`texture_request`, HEAD 900: variant =
   `use | format<<2 | size_drop<<3`, `first_level`, `total_levels`) and calls SceneDB `shared_textures::acquire`
   (`crates/external/scenedb/crates/scenedb_api/src/gpu/shared_textures.rs`).
2. SceneDB keeps one device texture per (asset, variant) per device (`Table.devices`) and one slot per `TextureStore`
   (`Table.slots`, `Held`). The slot is the index into the store's `Vec<Option<wgpu::Texture>>`
   (`gpu/assets.rs`: `TextureStore`, `max_slots <= MAX_TEXTURE_SLOTS = 16384`, `with_reserved_slots(max, 1)`: slot 0 is the
   white fallback). The slot is stable for the life of the (asset, variant) in that store; `replace(slot, texture)` swaps a new
   texture in (grow/trim), `vacate(slot)` drops the texture and keeps the id (`evict`, `evict_variant`), `unregister` frees the id.
3. The returned slot is written by the owner into the kind's GPU row: `GpuMaterial.tex_*` and `MaterialTextureData` slots
   (materials), `SpriteRow.atlas_layer` (sprites), `albedo_texture_index` (decals), `CableDefinitionRow.texture_slot`
   (cables), `p.info.y` (ui_editor), the voxel scene map's material rows (voxel). `u32::MAX` (`MATERIAL_NO_TEXTURE`) means none.
   These rows are rebuilt from asset paths when a component binds (for materials `plugins/vendor/materials/component/src/assets.rs`
   lines 95-111); the saved `.mat` files hold paths and numbers, never slots (V for the material files of the voxel reference
   project; **(U)** for the other kinds: scan every row type for `serde` before the ABI bump, see section 9).
4. The renderer's `SceneMaterialTextures::update` (`plugins/vendor/materials/feature/src/lib.rs` 149-185) read-locks the store
   and, every frame, loops `0..table.capacity()` calling `MaterialTextureTable::set(slot, guard.texture(slot))`
   (`plugins/vendor/materials/api/src/table.rs`). The table holds one `wgpu::TextureView` per slot, the views' addresses are
   stable, `bindings()` hands drawers the first `live` views (partially bound arrays) or all.
5. Every drawer binds the table as a binding array (`binding_array<texture_2d<f32>, N>`, one bind-group entry) or, where the
   device lacks binding arrays, one binding per texture (`MaterialBindingConfig::{append_layout_entries, append_bind_group_entries}`,
   `plugins/vendor/materials/api/src/material.rs`). Capacity: `helio_core::texture_table_capacity` (`helio-core/src/lib.rs` 253):
   bindless `min(max_binding_array_elements_per_shader_stage, TEXTURE_TABLE_LIMIT = 4096)` (16 on wasm/macOS/iOS/Android);
   expanded `min(max_sampled_textures_per_shader_stage - 5, max_bindings_per_bind_group - 3, 256)`, so 11 on a WebGPU baseline
   device.
6. Shaders read a texture by `scene_textures[slot]` through **one** sampler `scene_sampler` (default trilinear, 8x, repeat:
   `plugins/vendor/materials/component/src/sampler.rs`, owner `texture_sampling`). The expanded path is not a different shader: a
   string lowering (`plugins/vendor/materials/api/src/shader.rs`: `expand_texture_table`, `apply_webgpu_material_bindings`,
   `apply_webgpu_decal_bindings`, `expanded_sample_switch`, `expanded_extent_switch`, `explicit_gradients`) rewrites the
   source into one binding per texture plus a `switch` on the slot.
7. Demand: shaders note, per slot, the finest mip read (`texture_demand.wgsl`: `atomicMin` into `texture_demand[slot]` as
   `level + 16`, level relative to the bound view's first level). Only a kind's low-resolution feedback pass and compute stages
   record (`.agents/TEXTURE_STREAMING_PLAN.md`, "Texture feedback pass"). The host half is
   `engine_backend/src/scene/texture_demand_feedback.rs` (`TextureDemandFeedback::{record, poll}`, `decode_demand`) driven by the
   materials plugin root (`plugins/vendor/materials/src/texture_demand.rs`), which copies `0..live_slots` words into a
   `ReadbackRing` and carries, per copy, a snapshot of every slot's `SlotState` (generation, first_level, resident), read by
   `helio_component::texture_demand::slot_states` (HEAD `texture_assets.rs` 2411) under the registry and table locks.
   `submit_demand` (HEAD 2480) validates `(slot, generation)` against `StoreState.slot_generations`, applies `demand_want`
   (HEAD 2291), `Demand::observe/expire` (HEAD 1156) and `reconcile_detail` turns the target into `trim` / grow / `evict_variant`.

### Every reader of the table (V, by `grep scene_textures` over `plugins/` and the declarations)

| Kind | Shader | How it reads | Declares |
|---|---|---|---|
| materials | `api/shaders/material_surface.wgsl` | `sample_texture` (implicit derivatives), `material_graph_sample{,_level,_grad}` (graphs, routed by `route_graph_texture_samples`), `texture_demand.wgsl::texture_demand_extent` (`textureDimensions`) | the drawer declares |
| meshes gbuffer | `feature/gbuffer/shaders/gbuffer.wgsl`, `depth_material.wgsl` | through `material_surface` | `@group(1) @binding(3)` (demand 4, depth 5, params 6) |
| meshes forward | `feature/forward/shaders/forward_lit.wgsl` | through `material_surface` | group(1) binding(3) |
| meshes transparent | `feature/transparent/shaders/transparent.wgsl` | through `material_surface` | group(1) binding(8) |
| meshes rays | `feature/rays/shaders/mesh_hit_surface.wgsl` (+ `src/surfaces.rs`) | `material_surface` with `explicit_gradients` | group(1) binding(3) |
| meshes vg-shade / vg-raster | `feature/vg-shade/shaders/vg_shade.wgsl`; `vg_alpha.rs` generates `vga_sample_{grad,level}` with its own `switch` | `explicit_gradients`; alpha-only | group(1) binding(3) |
| voxel | `feature/shaders/scene_materials.wgsl` (group 2, `MATERIAL_TEXTURES` placeholder), `src/chunks/scene.rs` | `textureSampleLevel` with a computed lod, `textureDimensions`, **reads `.a` of the normal map** (the spread), bounds checks `slot < MATERIAL_TEXTURES` | group(2) binding(3) |
| sprites | `feature/batch/shaders/sprite_scene.wgsl` | `textureSampleLevel(.., 0.0)` | group(1) binding(1) |
| decals | `feature/shaders/decal_collect.wgsl` (compute) | `textureSampleLevel(.., 0.0)` | group(1) binding(1) |
| cables | `feature/src/cables.wgsl` | `textureSampleLevel(.., 0.0)` | group(1) binding(1) |
| ui_editor | `feature/shaders/ui_common.wgsl`, string-patched by `feature/src/pass.rs` 753 | `textureSampleGrad` | group(1) binding(1) |
| material graphs | `plugins/vendor/materials/component/src/graph.rs` 430-595 (`scene_textures[{}]` emitted into the graph string, `adapt_graph_wgsl`, `bind_graph_texture_samplers`, `route_graph_texture_samples`); `preview_program.rs` | PSGC's `textureSample*` | declares its own |

The Rust side of the layouts is built in `plugins/vendor/{cables,decals,sprites,ui_editor,voxel,water}/feature/src/*`,
`plugins/vendor/meshes/feature/{forward,gbuffer,rays,transparent,vg-dense,vg-raster,vg-shade}/src/*` and
`materials/{api/src/radiant/program.rs, feature/src/lib.rs, component/src/preview_program.rs}` through `MaterialBindingConfig`.
Bindings are numbered by hand in each WGSL file; a test per drawer checks the demand binding (`declared_demand_binding`).

Seven of these kinds do not go through `sample_texture`; 12 shader files contain the string `scene_textures`. That is the real
size of "every kind's texture reads".

## 1. The one design move that makes all five items cheap: one table-read function

All five items change *how a handle becomes a texel*: virtual id to physical slot (1), a normal-specific expression (2), a
sampler choice (3), a page-table path (5), and the demand note (4 and 5 feed from it). Today that is open-coded 12 times.

**Phase A (no behaviour change)** gives the table exactly one WGSL read API, owned by the materials api (it already owns
`scene_textures`, `scene_sampler`, the demand snippet and the expanded lowering):

```wgsl
// plugins/vendor/materials/api/shaders/scene_texture_table.wgsl  (new, //!use scene_texture_table)
fn scene_texture_entry(handle: u32) -> TextureEntry;                       // unpack, validate generation (phase C)
fn scene_texture_sample(handle: u32, uv: vec2<f32>) -> vec4<f32>;          // fragment: dpdx/dpdy taken here
fn scene_texture_sample_level(handle: u32, uv: vec2<f32>, level: f32) -> vec4<f32>;
fn scene_texture_sample_grad(handle: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32>;
fn scene_texture_extent(handle: u32) -> vec2<u32>;                         // full-chain size of level 0
fn scene_texture_valid(handle: u32) -> bool;                               // replaces `slot < MATERIAL_TEXTURES`
```

Each also notes demand (`texture_demand_note*`, which moves inside: no caller notes separately any more, so a kind cannot
forget). `sample_texture`, `material_graph_sample*`, `vga_sample_*`, voxel's `scene_sample`, sprites, decals, cables and
ui_editor all call these. The expanded lowering becomes **one** generator for these six functions
(`shader.rs::apply_webgpu_*` collapse into one `lower_scene_texture_table`), replacing the three string-pattern lowerings that
match each kind's spelling (`"return textureSampleLevel(scene_textures[texture_index], ..."` etc.).

Also in phase A: one generator for the table's WGSL declarations, `MaterialBindingConfig::wgsl_declarations(group,
first_binding)`, spliced where each drawer now hand-writes `scene_sampler`, `scene_textures`, `texture_demand`, so the bindings
phases C to E add (entries buffer, samplers, page tables) are written once. The existing per-drawer binding test stays.

Why first: with it, items 1, 2, 3, 5 each touch one WGSL file and one Rust layout helper, not 12 shaders and 25 layouts;
without it, every item is a second 12-file sweep with its own string rewrite. This is also the AAA norm: Unreal's
`Texture2D.Sample` over `FVirtualTexture`/bindless resource tables, Frostbite and Decima's material samplers go through one
engine function (**(U)** I know these as published descriptions, not from source).

**Deleted by A**: `texture_demand_note*` calls in the kinds; the three expanded-lowering patterns; `bind_graph_texture_samplers`
(graph.rs 565; it only renames a sampler the helper ignores); direct `scene_textures[...]` in every kind.

## 2. Item 1: virtual texture ids and a GPU indirection table

### 2.1 Decision and what it buys

A texture's id stops being a position in the binding array. Two numbers:

- **virtual id (vid)**: what rows hold. Allocated by SceneDB, 24 bits (16.7 million), stable while the (asset, variant) is held in a
  store. Never tied to VRAM. Entry cost 8 bytes, so a million ids is 8 MB.
- **physical slot**: the index in the bound array, `0 .. physical_capacity` (4096, 256, 11..16 as today). Held only while the
  texture has a `wgpu::Texture`. Slot 0 stays the white fallback.

An entry table (`array<u32>`, two words per vid) maps vid to physical slot and carries the other per-texture facts a read needs.
Consequences (all V as design properties, **(U)** as measurements):

- ids never run out (the "table is full" finding of `texture_slots.rs` becomes physical-slot pressure, section 2.6);
- `vacate` frees the physical slot at once and a revive may get another one; **no row is touched**;
- a stale row (id released and reused) reads the fallback instead of another texture: the generation check, which is option (c)
  of "Slots: freeing ids of unseen textures" in the follow-up plan (the scalable end state recorded there);
- what does not change: the number of textures that can be *sampled in one frame* is still `physical_capacity`; section 2.7.

### 2.2 The entry and the handle (the ABI)

Owned by SceneDB (it writes the entry and decides every field's value; the existing precedent is `TEXTURE_STORE_KEY`,
`MaterialRow` and `TEXTURE_DEMAND_BIAS` "tested to agree"): a new module `scenedb_api/src/gpu/texture_entry.rs` holds the bit
constants and pack/unpack, re-exported by `pulsar_scenedb::gpu`. The materials api WGSL snippet is generated with those
constants (same technique as `TEXTURE_DEMAND_BIAS` injected at `shader.rs` 737) and a test asserts the numbers.

```
handle (what a row stores, u32):  bits 0..24 vid | bits 24..32 generation       NONE = 0xFFFFFFFF (vid 0xFFFFFF never allocated)
                                  vid 0 / generation 0 = the white fallback, always valid
entry word 0:  bits 0..16  physical slot (0 = no texture bound: vacated, or first upload not whole)
               bits 16..24 generation (must equal the handle's, else the read is the fallback)
               bits 24..27 sampler class (0 = the project's default sampler, 1..=5 = anisotropy 1,2,4,8,16)   [item 3]
               bits 27..30 mode (0 plain, 1 normal from two channels (BC5), 2 tiled)                          [items 2, 5]
               bits 30..32 reserved
entry word 1:  bits 0..5   first resident level of the chain (the shader adds it to the demand level)
               bits 5..32  payload (mode 2: base of the texture's page-table block; otherwise 0)
```

Row fields stay `u32`. `texture_slot`/`resident_slot*` keep returning `u32` (now a handle); renaming the many `slot` variables
is not part of the work, the doc comments are. The handle is the same width as today's slot, so no row layout moves.
Generation is 8 bits: a stale row is caught unless its id was reused 256 times since it was written (needs the user, N6).

### 2.3 SceneDB (repository `crates/external/scenedb`; `scenedb_api` declares, `scenedb_impl` implements; ABI 9 to 10)

Files: `scenedb_api/src/gpu/assets.rs` (`TextureStore` and its boundary block), `scenedb_api/src/gpu/shared_textures.rs`,
`scenedb_api/src/gpu/texture_entry.rs` (new), `scenedb_api/src/runtime.rs` (`ABI_VERSION`, 9 now), and the matching
`scenedb_impl/src/gpu/{assets.rs, shared_textures.rs}`, `scenedb_impl/src/telemetry.rs` (reads `slot_count()`/`texture(slot)`
to list textures: moves to the id space) and `scenedb_impl/src/gpu/buffer_registry.rs` (the `TEXTURE_STORE_KEY` registration
records `slot_count()`). Tests: `scenedb_api/tests/{gpu_assets.rs, gpu_shared_textures.rs, gpu_texture_mips.rs}` plus new ones.

`TextureStore` changes (names are the contract, signatures to be finished by the implementer):

- Fields: `ids: Vec<IdRecord>` (generation u8, `Option<wgpu::Texture>`, physical `Option<u16>`, sampler u8, mode u8, first_level u8,
  payload u32), `physical: Vec<Option<u32 /*vid*/>>`, `physical_free: Vec<u16>` (LIFO), `id_free: VecDeque<(u32, quarantine_until)>`,
  `entries: Vec<[u32; 2]>` (CPU shadow of the GPU table), `journal: ChangeLog`, `tick: u64`.
- `with_reserved_slots(max_slots, reserved)` keeps its name and meaning for the *physical* table; ids have their own cap
  (`MAX_TEXTURE_IDS = 0xFF_FFFE`). `MAX_TEXTURE_SLOTS` (16384) stays as the physical ceiling and is **below** the 16-bit field.
- Allocation: `register*` takes a vid (reuse only after a quarantine of `QUARANTINE_TICKS = 8` calls of `advance_uploads`, longer
  than the demand ring plus the reset, so a demand word of the old texture is read before its id reappears) and a physical slot
  **when the texture is complete** (`register`, `register_mips`, `register_shared`, and a staged upload on completion). A staged
  upload shows entry physical 0 until then. The physical table full is `TextureError::PhysicalSlotsExhausted` (new variant), and
  the finished texture is **not** kept unbound: it is dropped and the vid stays vacant, so the owner can evict something and retry
  (section 2.6). `SlotsExhausted` is reserved for ids (never in practice).
- `replace(vid, texture)`: same physical slot, entry word 1 (`first_level`) rewritten only if it changed. No row, no table-slot move.
- `vacate(vid)`: drop texture and staged work, `physical_free.push`, entry word 0 physical := 0, journal it. `evict`/`evict_variant`
  call this. **Revive** is `register_mips_staged(.., replace: Some(vid), ..)`: on completion a physical slot is taken (maybe another).
- `unregister(vid)` / `release(asset)`: generation += 1, id into quarantine, physical freed.
- `set_sampler(vid, class)`, `set_mode(vid, mode)`, `set_payload(vid, p)`: entry writes with no texture work (items 3, 2, 5).
- Reads for the renderer: `id_count()` (high-water mark), `physical_capacity()`, `version()` (atomic, cheap), `changes_since(cursor,
  &mut Vec<Change>) -> Cursor` (a bounded journal of `Entry{vid, words}` and `Physical{slot, Option<texture>}`; a cursor older than
  the journal is answered with `Resync`), `entry(vid)`, `texture_at(physical)`. `slot_count()` is deleted (callers named in 2.4).

`shared_textures` (`Held.slot`, `Residency.slot`, `Begin::Slot`, `acquire` return) stays shaped as it is: its "slot" is the handle.
`Table.slots: HashMap<Key, Held>` is keyed per store, so ids are per store, as slots are. `trim`, `evict_variant`, `release` call the
store verbs above. **A request made while the physical table is full and the variant has no texture** returns
`SharedTextureError::Store { error: PhysicalSlotsExhausted, .. }`; its `produce` has not run if it is checked in `begin` (it must be:
P2-5 noted that the owner's `produce` runs before the store refuses; `begin` now asks `physical_free()` for a request that needs a
fresh physical slot and answers early).

### 2.4 Who consumes it (files, exact)

- `plugins/vendor/materials/feature/src/lib.rs` (`SceneMaterialTextures::update`): replace the `0..capacity` loop and
  `slot_count()` check with the journal: for each `Physical{slot, texture}` call `table.set(slot, texture)`, for each `Entry` write
  into the renderer's **own** entry buffer. One `queue.write_buffer` per contiguous dirty span; growth of the buffer doubles it, bumps
  the table's `version` (bind groups rebuild as they do for a view change). Why per renderer and not one shared SceneDB buffer: the
  views (physical to texture) are per renderer and updated at that renderer's frame; a shared entry buffer written by the store could
  say "vid 7 is physical 9" while a second renderer of the same store still binds physical 9 = the old texture until its own update.
  A per-renderer copy updated in the same `update` that sets the views is consistent by construction, and costs `8 B x ids` per
  renderer. It also removes the O(capacity) per-frame loop.
- `plugins/vendor/materials/api/src/table.rs` (`MaterialTextureTable`): `entries: wgpu::Buffer` + `entry_capacity`, `set_entry`,
  `apply(changes)`; `demand` buffer sized to `id_count()` (power of two growth; `create_demand_buffer(device, ids)`);
  `bindings()` gains `entries`. `set` keeps its checks (filterable single-layer 2D). `refresh_refs` rebuilds all views per `set`:
  batch it (one refresh per `apply`).
- `plugins/vendor/materials/api/src/material.rs`: `MaterialBindingConfig::{binding_count, append_layout_entries,
  append_bind_group_entries, demand_binding, feedback_*_binding, append_*}`: one more binding (the entries, read-only storage,
  visible to every stage that samples) after the textures, then the samplers (item 3), then demand, feedback depth, params. All the
  offsets derive from `binding_count()`, so only that function and `past_textures` in `shader.rs` move; the WGSL declarations come from
  the phase-A generator.
- `helio_component/src/texture_assets.rs` (HEAD numbers): `note_bound` (1561) and `bump_generation` (1701) **deleted** (SceneDB owns the
  generation); `StoreState.slots`, `slot_generations`, `slot_generation`, `slot_states` (2411) deleted with `SlotState`
  (`texture_demand.rs`); `BoundEntry.slot` becomes the handle, `generation` removed; `submit_demand` (2480) validates a demand entry by
  `entry(vid).generation` only if still needed (the quarantine makes stale words impossible within a ring, section 2.5);
  `evict_unseen` (2313) unchanged in meaning but now also runs under physical pressure (2.6); `texture_error` (about 2590) message.
- `helio_component/src/{texture_slots.rs, texture_report.rs, texture_demand.rs}`: `texture_slots` counts physical slots in use /
  `physical_capacity()` (today "in use / capacity" per P5a-2 is held slots against `texture_table_capacity` less the reserved one);
  `texture_report` columns "slots" become "vid" and "physical" (a vacated texture shows no physical slot).
- `engine_backend/src/scene/helio_bridge.rs` 346-360: the store is created with the *physical* capacity as today; nothing else.
- `engine_backend/src/scene/texture_demand_feedback.rs`: `live_slots` (332) becomes `id_count`; `decode_demand` (74) loses its
  `slots: &[Option<SlotState>]` argument (section 2.5); `InFlight.slots`, `pending`, `now`, `spare` deleted.
- Kinds: only the generated declarations and the phase-A calls change, no kind knows entries.

### 2.5 The feedback is indexed by virtual id (decision and reason)

Options: (a) physical slot, (b) virtual id.

(a) is bounded (16 KB) but a vacated texture has **no** physical slot (it is 0, the fallback), so a view naming an evicted texture
would write word 0 for all of them and the host could not say which texture to revive. Revive is the point of item 1, so (a) fails.
**(b) is chosen**: `texture_demand[vid]`, one atomic u32 per id, sized to `id_count()`.

Three consequences, all simplifications:

1. The shader writes an **absolute** level: `word = (level_rel + entry.first_level) + TEXTURE_DEMAND_BIAS`, where `entry.first_level`
   is read in the same fetch as the physical slot. So the host needs no snapshot of what each slot held when the buffer was reset
   (`SlotState`, P3-1/P3-2, the registry and table locks once per measurement are gone) and a trim or grow between the write and the
   read cannot misattribute a level.
2. A texture named while it has no physical slot (entry physical 0) writes the reserved word `DEMAND_VACANT_NAMED = 0xFFFFFFFE`
   through `atomicMin`: it only survives if nothing real was written, and the host reads it as today's "not resident: ask for the floor"
   (`decode_demand`'s `u8::MAX` entry). `TEXTURE_DEMAND_UNSEEN` stays `0xFFFFFFFF`.
3. Stale words: a word is attributed to a vid; a vid is not reused for `QUARANTINE_TICKS` after release, longer than the ring
   (`DEMAND_RING = 3`, up to `readback_ring_depth` 16 is a setting: the quarantine is `max(8, ring_depth + 2)` ticks, passed by the
   owner). The shader also writes nothing when `entry.generation != handle.generation` (a stale row).

Cost: the copy, reset and decode are O(ids), not O(capacity). 100 000 ids is 400 KB per measurement and a 0.1 ms decode; a million
is 4 MB and about 1 ms (**U**, measure). Mitigation if measured to matter, the AAA shape (Unreal's virtual-texture feedback is a
compact list of requests, not a dense table): a small compute pass at the end of the feedback pass appends the ids whose word is not
`UNSEEN` to a list with an atomic counter, and only `count + list` is read back (O(touched)). It replaces the dense copy, it does not
sit beside it: decide once from the measurement, in phase C.

### 2.6 Evict, vacate, revive, trim with the indirection

| Operation | SceneDB | Entry/journal | Table views | Rows |
|---|---|---|---|---|
| grow / trim (`replace`) | same vid, same physical | word 1 `first_level` | `set(physical, new texture)` | none |
| `evict_variant` (VRAM pressure, unseen) | `vacate`: texture dropped, **physical freed** | word 0 physical := 0 | `set(physical, None)` | none |
| revive (a view names a vacated vid; `decode_demand` gives the floor) | staged upload with `replace: Some(vid)`, physical taken at completion (LIFO: usually the one just freed, by chance not contract) | word 0 physical := new | `set(new, texture)` | none |
| `release(asset)` | generation += 1, id into quarantine, physical freed | entry cleared | `set(physical, None)` | stale handle reads the fallback |
| physical table full | `PhysicalSlotsExhausted` | none | none | texture not made |

New policy trigger in `helio_component` (`evict_unseen` and a new `relieve_physical`): when `physical_free()` is under
`streaming.texture_slot_warn_percent` of capacity (the existing key, 90 percent used by `texture_slots`), evict the unseen variants
(coldest `Demand.last_seen` first) **whether or not VRAM is under pressure**: before, eviction needed 75 percent of the VRAM budget
because it did not free ids; now it frees the scarce resource. A texture that is evicted and revived within `MIN_RESIDENT_MS`
(tuning, 2 s, on the feedback clock) is not evicted again for slot pressure (hysteresis against thrash on devices with 11 slots).

Revive latency: the vacated texture reads the fallback (white) until its first upload is whole, as today
(`TEXTURE_STREAMING_PLAN.md` P5a-1). Its **coarse tier** is a 128-texel texture, so the revive is a staged coarse upload first
(the existing "coarse first, then the full cook" path), then grows: the white flash is shorter than today's, because the id is no
longer scarce and eviction can be more eager. **(U)** whether the texture should keep its coarse tier resident through eviction
(then it keeps a physical slot, which defeats the point on the expanded path): measure revive latency in phase C.

### 2.7 Bindless, expanded, baseline limits

- **Bindless (desktop D3D12/Vulkan).** One 8-byte storage-buffer load per sample (the same entry serves items 1 to 3 and 5: it is
  *one* extra read, not three), ALU to unpack (about 6 ops) and one generation compare. The load is from an L1/L2-hot line (the
  pixels of a draw share a material, hence a few vids). Dependent: fetch entry, then descriptor index, then the sample; the entry
  fetch cannot be hoisted above the material row fetch it follows. **(U)** the per-sample number; measured by phase A's bench (below).
- **Expanded (no binding arrays, 11..256 slots).** The switch is on `physical` (read from the entry) instead of the row slot:
  same code size as today. The storage buffer is a new binding in the table's bind group and one more *storage buffer per stage*:
  the G-buffer fragment stage already declares 13 read-only storage buffers (P3-9) against WebGPU's default 8, so those drawers
  already require the adapter's own limits; the entry buffer adds one (14). It does not make a baseline browser device worse than it
  already is **(U)**: not checked in a browser. Table capacity (`texture_table_capacity`) loses one `max_bindings_per_bind_group`
  slot more (`- 3` becomes `- 4`; item 3 adds the samplers: section 4). On a 16-texture-binding device the table stays 11.
- **What item 1 does not do on the expanded path.** Ids no longer run out, but only `physical_capacity` (11 on a baseline device)
  textures can be bound, hence sampled in a frame. The CPU cannot know which textures a frame samples (materials are picked per
  pixel), so physical slots go to the textures the feedback names, and the rest read the fallback: **exactly today's behaviour**,
  with churn instead of a hard stop. The only designs that remove that limit are a floor atlas or the tiled cache (item 5, one binding for
  all textures): needs the user, N2.
- **Raising the physical table.** `TEXTURE_TABLE_LIMIT = 4096` is a self-imposed cap (`helio-core/src/lib.rs` 165-182: the
  per-reader cost of a bind group of that many descriptors, and wgpu validating every view of a bound group once per pass). With ids
  decoupled it could follow the device (`max_binding_array_elements_per_shader_stage`). Not part of this batch; needs the user (N5).

### 2.8 Saved projects

Nothing persisted holds a slot (3 in section 0; **(U)** for kinds other than materials until the scan in section 9 runs). The handle
is the same width in the same fields. The cooked texture container (`PTX2`) and the derived cache are untouched by item 1.
The ABI bump (SceneDB 9 to 10) rebuilds every plugin built against SceneDB: the three pins and the plugin DLLs (`/bump-deps`);
the DLL plugins check `ABI_VERSION` at load (`scenedb_impl/src/runtime.rs`), so a stale one is refused, not mis-run.

## 3. Item 2: BC5 for normal maps

### 3.1 What exists (V)

`TextureUse::Normal` cooks as `CookFormat::Bc7` (or `Rgba8`) with `wgpu_format(.., false)` = `Bc7RgbaUnorm`
(`helio_component/src/cooked_texture.rs` 51-57, 170-177). The mip chain is `helio_core::texture_mips::mip_chain(.., TexelKind::Normal)`:
each level's direction is unit again and **alpha holds the mean normal's length** (`cooked_texture.rs` 24-28, 105-108). Shaders read
it: `material_surface.wgsl` 175-185 (`normal_spread = normal_sample.a`, `specular_aa_roughness`), `voxel/.../scene_materials.wgsl` 205-215
(`textureSampleLevel(..).a`, `normal_map_roughness`). `intel_tex_2` has `bc5::compress_blocks(&RgSurface)` (V in the registry source
`intel_tex_2-0.5.0`; **(U)** the version `Cargo.lock` pins).

### 3.2 Design

- **Cook** (`cooked_texture.rs`): `CookFormat::Bc5` (code 2; `PTX2` container unchanged: an unknown code is refused today, and older
  files only ever hold 0 and 1); `level_bytes` = 16 per 4x4 block as BC7; `CookFormat::best_for(features, w, h, usage)` gains the
  use: `Normal` and BC available and sizes % 4: `Bc5`; else `Rgba8` (a device without BC keeps today's RGBA8 normal with alpha).
  `wgpu_format(Bc5, _)` = `wgpu::TextureFormat::Bc5RgUnorm`. The compressor input is the (x, y) pair of the unit normal.
  `CookFormat::ALL`, `label`, `from_code` and the derived-cache key (`cook_settings`, `texture_groups.rs` 1216: it already contains the
  format) change; `COOK_VERSION` 3 to 4 (the mip filter does not change, the *format chosen per use* does; bumping avoids a doubt
  about old normal cooks). Old normal cooks (`format=bc7;use=normal`) are simply other keys; the disk LRU removes them.
- **Variant** (`texture_assets.rs::texture_request`, HEAD 900): format needs two bits (`use | format<<2 | size_drop<<4`), so the packing
  moves and `texture_report::decode_variant` (P6-2) must move with it. Fix P6-2 here: `texture_assets` exposes `decode_variant`, the
  report calls it, the duplicate is deleted.
- **Entry**: mode 1 (normal from two channels) is set by the owner from the format actually chosen (`Bc5`), `set_mode` or at register.
  No `if kind == normal` in any shader: the *texture* says how to be read, the same texture read from a graph as a colour is a
  different variant (BC7 sRGB) because `TextureUse::strongest` makes it a colour (`cooked_texture.rs` 155).
- **Sampling** (`scene_texture_table.wgsl`, the one place): after the read, `if e.mode == MODE_NORMAL_RG { t = scene_normal_from_rg(t); }`
  with `scene_normal_from_rg` returning `vec4(t.rg, sqrt(max(0, 1 - dot(xy, xy))) * 0.5 + 0.5, SPREAD)` with `xy = t.rg * 2 - 1`.
  The result is in the same 0..1 encoding the consumers decode (`* 2 - 1`), so `default_pbr_surface`, graph normal nodes and voxel need no
  change except for `SPREAD` (below). **Graph-compiled materials** sample normals through `material_graph_sample*`, which call this same
  function: users' graphs behave as before. Mips: filtered in RG (the `mip_chain` normal filter already renormalises per level).

### 3.3 The spread problem (found, needs the user)

BC5 has two channels: the mean-normal length that today rides in alpha has no home. Consumers: `default_pbr_surface` (specular AA),
voxel's roughness, graphs that read `.a`. See N1 for the options; the plan assumes nothing: phase D1 ships the sampling expression with
`SPREAD = 1.0` as a named constant in the one function, and the cook keeps BC7 for a texture/group until N1 is answered. (If N1 is
answered "keep BC7 for textures that need spread", the group value `normal_format` is the switch.)

### 3.4 Cost, tests, saved projects

Memory: BC5 is 16 bytes per 4x4 block, **the same size as BC7** (both 8 bits per texel). The saving the follow-up plan states
("halves normal-map memory") is **not** true for BC7 against BC5 on the GPU: both are 128 bits per block. What BC5 buys is quality (two
independent 8-bit-ish channels with their own endpoints, no cross-channel error) and, with the RG pair, an exactly unit reconstructed z;
what it costs is the alpha channel. **The memory claim needs correcting in the plan text and told to the user (N1 first line).**
Against RGBA8 (the no-BC fallback) it is 4x smaller. (V: BC7 and BC5 block sizes are both 16 bytes in the format table of `wgpu`;
`level_bytes` already uses 16.)

Tests: CPU (in `cooked_texture.rs` tests and a new `helio_component/tests/bc5_normals.rs`): container round trip with code 2, level
lengths, `without_top_mips` block alignment, decoded RG error against the input over 1000 random unit normals (bound: the BC5 error,
measured, not guessed), z reconstruction length within 1/255 of 1. GPU (`materials/tests/`): a 4x4 normal map in BC5 sampled through
`sample_texture` and through `material_graph_sample` gives the same xyz as the RGBA8 path; the render regression normals case
(`.agents/RENDER_REGRESSION.md`) within its tolerance. Saved projects: nothing persisted changes; the first open recooks normals once
(the disk cache key moves), a visible one-time cost on a large project: report it with the numbers.

## 4. Item 3: per-group anisotropy

### 4.1 Design

- **Group values** (`helio_component/src/texture_groups.rs`: `GroupValues` 97, `legacy`, `finest` 126, the built-in `color`, `normal`,
  `data` registrations 189-230, `register_settings` 1271, `resolve` 1149, `Quality::values` 490): new field `anisotropy: u32`
  (`INHERIT = -1` = the project's `texture_sampling.anisotropy`, else 1 to 16, rounded down to a class 1, 2, 4, 8, 16). Settings key
  `<id>_anisotropy` beside `<id>_max_size`; presets: low 2, medium 4, high 8, ultra 16 for colour and normal, 1 for data
  (**tuning**, set from the measurement of cost below). `finest` takes the larger. Live: it changes an entry, not a texture.
- **Entry**: `sampler class` bits 24..27 (2.2). helio_component maps a group value to a class with a function that lives with the
  entry ABI (`pulsar_scenedb::gpu::texture_entry::sampler_class_for_anisotropy`), so core knows no plugin. A change of groups calls
  `TextureStore::set_sampler(vid, class)` for the entries whose resolved value changed (`refresh_group_values`, HEAD 2339) with no upload.
- **Sampler set** (materials, `table.rs` + `component/src/sampler.rs`): the table creates one sampler per class from the project's
  `texture_sampling` filter/wrap and the class's anisotropy (class 0 = the project's own `anisotropy`; classes 1..=5 = 1, 2, 4, 8, 16).
  Filter and wrap stay global (only anisotropy is per group, as confirmed). Anisotropy on a nearest/bilinear filter stays ignored.
- **Shader**: `scene_texture_read` chooses the sampler by `e.sampler`. A `switch` around `textureSample` needs uniform control flow
  for implicit derivatives, so the one function takes the gradients first and calls `textureSampleGrad` in every case: the expanded
  path already does this (`expanded_graph_switch`: "No implicit derivative inside a switch: take them first"), so this extends it to
  every read. `textureSampleGrad` with the same gradients equals `textureSample` by definition **(V: spec)**, **(U)** its speed on
  Intel and Apple GPUs.
- **Bindings**: six samplers (`scene_sampler_0..5`) at fixed bindings after the entry buffer, in both modes. Bindless: six `sampler`
  bindings, not a `binding_array<sampler>` (**(U)** whether wgpu's `TEXTURE_BINDING_ARRAY` covers sampler arrays; avoided on
  purpose, six fixed bindings are portable and the `switch` over six constants is cheap). Expanded: the table capacity formula loses
  five more bindings (`- 3` to `- 9`) and a baseline WebGPU device (16 sampled textures, 1000 bindings per group, 16 samplers per
  stage) keeps `min(16 - 5, ..) = 11` texture slots, since samplers count against the sampler limit, not the sampled-texture limit
  (**(U)**: `max_samplers_per_shader_stage` is 16 on baseline and `helio-xr/src/context.rs` 245-261 already asks for it).
  The expanded `switch (physical) { case i: switch (sampler) {..} }` is up to 256 x 6 `textureSampleGrad` statements. **Risk (U)**:
  shader compile time on D3D12/FXC and Tint. Measure in phase D2; the mitigation that costs capability is N3.
- `bind_graph_texture_samplers` (graph.rs 565) is already deleted by phase A.

### 4.2 Tests and cost

CPU: `GroupValues` round trip through the settings schema (the existing tests in `texture_groups.rs` 1452-1640 extended); a texture
claimed by two groups takes the larger class; class mapping 1..16 to 0..5 exhaustive. GPU (`materials/tests/texture_sampler_classes.rs`,
new): a 64x1 checker plane at a grazing angle, read with class 1 and class 5, the lod differs as the sampler's anisotropy says, and a
second texture in the same draw with the other class reads with its own sampler (the claim "each slot names its sampler").
Measurement: GPU ms of the shading pass with 4 textures per pixel at 1080p, class 5 against class 1 on a grazing floor, and the
`switch` against one fixed sampler (the cost of the choice itself, mean of alternating rounds as `texture_feedback_bench.rs` does).

## 5. Item 4: velocity-predicted demand (setting, default off)

### 5.1 Finding: camera velocity cannot be the predictor

The follow-up plan describes it as "adds camera motion as a residency input". The policy sees, per texture, a mip level and a time
(`Demand.target`, `last_seen`, `last_met`, HEAD 1156). It has no distance, no object, no screen footprint: to turn a camera speed into a
finer level it would need the distance from the camera to the surfaces that sample that texture, which only the shader knows. A camera
speed alone cannot say "this texture will be 1.3 levels finer in 500 ms".

### 5.2 Design: the trend of the demanded level (works for a moving camera and a moving object)

In `Demand` (`helio_component/src/texture_assets.rs`) keep per device texture an exponentially smoothed rate of change of the wanted
level in levels per second on the feedback clock (`rate`), updated by `observe` from the previous `(want, now)`. When the rate is
finer-ward (negative: the texture is getting closer) and the setting is on, the level the policy asks for is
`want - ceil(-rate * lead_s)`, clamped to at most `max_levels` finer than measured and to the floor/budget as today. Coarser-ward rates
change nothing (shrinking stays timer-driven: prediction must not make memory drop earlier).

- Settings (`crates/core/pulsar_settings/src/project/streaming.rs`: add to `defaults`, `keys`, `ranges`, `StreamingPolicy`, the schema
  block near `DEMAND_MARGIN_LEVELS` 162, 188, 214, 250, 277, 338, 465; `.agents/SETTINGS.md`): `texture_demand_predict` (switch,
  **false**), `texture_demand_predict_lead_ms` (default 500, 100 to 4000), `texture_demand_predict_max_levels` (default 2, 0 to 4).
  Applies live through the cached policy (`texture_policy::current()`); `depends: texture_demand_enabled`.
- Cost: with it on, resident memory rises by up to `max_levels` levels on approaching textures (4x per level for the textures in motion
  toward the camera) and a texture may be asked for a finer level it never reaches. Measured as resident bytes with the setting on and
  off along the same camera path (phase D3).
- Files: `texture_assets.rs` (`Demand`, `observe`, `submit_demand` call site), `texture_policy.rs`, the settings file, `SETTINGS.md`.
  No camera type enters core or `helio_component`.

### 5.3 Tests

CPU only (the clock is injectable: `FeedbackClock`, `FastTimers` in the existing tests): rate of a texture whose wanted level falls one
level per second predicts 2 finer with `lead 2000`; a rising rate predicts nothing; the clamp to `max_levels`, the floor and the
budget; the setting off is bit-for-bit today's `observe`; a flicker between two levels does not accumulate a rate.

## 6. Item 5: tiled residency as an opt-in per texture group (two paths accepted)

Everything here is staged as the user said: V0 measure, V1 cache and tables, V2 tile feedback. V1 and V2 below are the design to be
re-confirmed against V0's numbers (the gate is in 6.1); they are specified now so the entry ABI and the phase-A function leave room.

### 6.1 V0: measure before building

Question: for the textures a real camera path touches, how many bytes of 128x128 BC7 tiles are touched against the bytes the whole-level
path holds?

Method: after phase A (the single note site), add to the feedback note a measurement-only branch **behind a pipeline-overridable
constant** `TEXTURE_TILE_MEASURE` (a constant, not a setting, compiled out by default; replaced by the real tile feedback in V2, so it is
not a leftover): `atomicOr` a bit into `tile_bits[base[vid] + tile / 32]` where `tile` is the 128-texel tile of the demanded level
containing the sample's uv (plus the neighbours the bilinear footprint reaches). The host (`helio_component`, a new `texture_tiles.rs`
for the report, and `texture_report.rs`) accumulates, per texture: tiles touched in the last second, tiles ever touched, tiles at the
demanded mip, and bytes (16 KB per tile; a border of 4 texels is 136x136 = 18.5 KB, 13 percent more). They appear as columns of the
Memory Explorer "Textures" view (`ui_log_viewer/src/utils/texture_view.rs`: it already sorts and filters) and in the exported report.
Runs: the Bistro (project name in `.agents/GAMEPLAY.md` 275 and 663; **the path is not written in the docs and I did not find it under
`D:\Pulsar Projects` or `D:\`**: ask the user where it is) and `C:\Users\redst\Downloads\voxel-reference-project` (1 824 images,
7.6 GB of assets: `assets/{audio,city_square,meshes,zeroday}`, 1 671 jpg and 153 png; V by file count), a 60 second scripted camera
path (the MCP tools drive the editor/game: `.agents/MCP.md`), interleaved A/B with the feature off, mean of 3 runs.

Report per project and per group (`color`, `normal`, `data`): textures by size class (under 1024, 1024, 2048, 4096 and up), resident
bytes under demand (today), whole-level bytes at the demanded mips, tile bytes touched (1 s window, p50 and p95 frame; session union),
and the share of texture VRAM in textures of 2048 and up.

**Gate (tuning, the user may change it): proceed to V1 only if, on at least one project, tiling would hold at least 25 percent fewer
texture bytes than today's resident bytes at the p95 frame for the textures of 2048 and up.** If not, item 5 stops after V0 with the
numbers recorded, and the whole-level path is the only path (the user's "two paths accepted" is then not spent).

### 6.2 Opt-in per group

`GroupValues.tiled: bool` (`<id>_tiled`, default false in every preset; `finest` takes `tiled` only if **all** claiming groups say
tiled: a texture one group wants whole stays whole). A tiled texture's variant has a bit (`TILED`), so the same image sampled as whole
and as tiled are two device textures (they are different GPU forms). Minimum size: textures smaller than 2 x tile stay whole
whatever the group says (`min_tiled_size`, tuning).

### 6.3 V1: page cache and tables (design)

- **Cache.** One `texture_2d_array<f32>` of BC7 pages (`wgpu::TextureFormat::Bc7RgbaUnorm` with a `Bc7RgbaUnormSrgb` view format:
  **(U)** wgpu allows `view_formats` between the two BC7 variants), page = tile 128 + border 4 on each side = 136 x 136 texels
  (block aligned: 34 x 34 blocks, 18.5 KB), `layers = pool_pages` (a setting, `streaming.texture_tile_cache_mb`, the one more budget
  of G1.2). Layers per array are limited by `max_texture_array_layers` (256 baseline, 2048 native): several arrays, a fixed small
  number of bindings (4), selected by `page.array`. Owner: the materials api table (the cache is a texture-table resource like the
  views); SceneDB owns the *residency data* (which page holds which tile) as it owns textures.
- **Page table.** `array<u32>` per tiled texture block: for each mip level at or above the tile size, a 2D grid of entries
  `{resident: 1 bit, array: 2, layer: 11, ...}`, a header word with the full size. Mip levels smaller than a page (the **tail**, down to
  1x1) stay in an ordinary whole texture with an ordinary physical slot (it is the coarse tier that exists today). So a tiled texture =
  one tail physical texture + pages: it costs one physical slot, not zero (this keeps a never-missing floor: a page not resident falls
  back to the coarsest resident ancestor, ending at the tail).
- **Sampling** (the same one function, `e.mode == MODE_TILED`): compute the lod from the gradients, choose `level`, look up the page
  table at `(level, tile)`; walk up levels until a resident page (bounded loop, 4 iterations, then the tail); `uv_in_page`
  = `border + frac * 128`; `textureSampleGrad(cache, sampler_class, uv, layer, dx', dy')` with the gradients scaled to the cache
  texel size. Trilinear between two levels = two page reads. **Anisotropy**: pages carry a 4 texel border, which bounds the
  anisotropic footprint a page can serve; the tiled path clamps the sampler class to `min(class, border limit)` (Unreal's virtual
  textures make the same trade, **(U)**: its default border 4 and `r.VT.MaxAnisotropy` 8 as I remember them from published docs; not
  verified from source). Per-group anisotropy above that limit is silently capped for tiled groups and shown as such in the settings
  page text (the description of the group's `tiled` key says so).
- **Cost per sample (tiled textures only)**: entry (shared with the whole-level path), page-table read(s) (1 to 4), cache fetch. Whole
  textures pay the mode branch only. The branch is per texture and divergent only where a draw mixes the two (tiled terrain next to
  whole props): acceptable (**(U)** measured in V1).
- **Eviction**: a page allocator with LRU over `pool_pages` in `helio_component` (policy) and SceneDB (the table and the
  `wgpu::Texture` array: `TextureStore::tiled`), page upload through the existing staged upload budget
  (`advance_uploads`: one band per page, the existing `UploadBudget`). A page source is the cooked mip bytes sliced by tile (the BC7
  levels are tightly packed rows of blocks, `cooked_texture.rs`, so a tile is 34 rows of 34 blocks with a border from neighbours: cut
  at upload from the resident cooked level; the cooked form is read from the residency cache or the derived file, ranged reads of the
  derived file are **not verified** (the plan's unverified list, `derive_cached` ranged reads)).
- **Files**: SceneDB (`gpu/assets.rs` tiled verbs, new `gpu/tiles.rs`), `helio_component` (new `texture_tiles.rs`: page allocator,
  request merge, policy; `texture_assets.rs` the mode; `cooked_texture.rs` the tile slicing; `texture_groups.rs` the group value),
  materials api (`table.rs`, `scene_texture_table.wgsl`, `material.rs` bindings). V1 can be tested with the tiles requested by a CPU
  list (no feedback): a test texture whose pages are all made resident equals the whole-level sample within filtering tolerance.

### 6.4 V2: tile feedback (design)

Today's feedback is one word per texture (finest level). Tiled textures add a **request bitmap** indexed by page-table entry:
`atomicOr(&tile_requests[page_index / 32], 1 << page_index % 32)` at the page of the sampled `(level, tile)` and its bilinear
neighbours, in the same feedback pass at the same note site (the V0 measurement constant becomes this). The host reads it through the
same `ReadbackRing` (a second buffer in `TextureDemandFeedback`), merges per device texture, grows pages at once, drops by the LRU and
the shrink delay. Size: 1 000 tiled 4K textures = 1.4 M tiles = 170 KB of bitmap; read the live prefix, or the compaction pass of 2.5
(here it is more clearly the right tool: the touched set is small against the table).

### 6.5 What stays a decision after V0

The numbers decide whether V1 happens; N2 (the expanded path) and N4 (anisotropy cap) are asked before V1 starts.

## 7. Phases, owners, order

"Owner" is the engineer role. Files are the disjointness unit: two parallel phases never share a file. Items waiting on the four
current engineers say which.

| Phase | What | Files (all of them) | Waits for | Runs in parallel with |
|---|---|---|---|---|
| **P0** | Repair `texture_assets.rs` (the repeated block) | `helio_component/src/texture_assets.rs` | helio_component engineer | nothing (blocks every phase that edits the file) |
| **A** | One table-read function and one declaration/lowering generator, **no behaviour change** (handle is still the slot). Includes the phase-A micro-benchmark (below) | `materials/api/{shaders/*, src/{shader,material,table,radiant/program,vg_alpha,lib}.rs}`, `materials/component/src/{graph,preview_program}.rs`, `meshes/feature/*/{shaders,src}`, `voxel/feature/{shaders/scene_materials.wgsl,src/chunks/scene.rs}`, `sprites/feature/batch`, `decals/feature`, `cables/feature`, `ui_editor/feature`, `water/feature/src/lib.rs`, tests in `materials/tests/*` | materials, meshes, voxel engineers done | B, D1a, D3 |
| **B** | SceneDB: ids, physical table, entries, journal, generation, quarantine, `set_*`, ABI 9 to 10, pins | `crates/external/scenedb/**` only, then the three pins (`/bump-deps`) | nothing | A, D1a, D3 |
| **D1a** | BC5 cook only: `CookFormat::Bc5`, `best_for(use)`, container code, `COOK_VERSION`, CPU tests | `helio_component/src/cooked_texture.rs`, new `helio_component/tests/bc5_normals.rs` | N1 answered for the format policy; code can be written behind it | A, B, D3 |
| **D3** | Velocity prediction (item 4) | `helio_component/src/{texture_assets.rs (Demand), texture_policy.rs}`, `pulsar_settings/src/project/streaming.rs`, `.agents/SETTINGS.md` | P0 | A, B, D1a |
| **C** | Integration: handles in `helio_component`, journal consumption in the table, per-id demand, delete `SlotState`, shader reads entries (items 1 and the entry bits of 2, 3, 5 present but zero) | `helio_component/src/{texture_assets,texture_demand,texture_slots,texture_report}.rs`, `engine_backend/src/scene/{texture_demand_feedback,helio_bridge}.rs`, `materials/feature/src/lib.rs`, `materials/src/texture_demand.rs`, `materials/api/{shaders/scene_texture_table.wgsl,texture_demand.wgsl, src/{table,material,shader}.rs}`, every drawer's generated bindings, tests | A, B, D3 | nothing |
| **D1b** | BC5 sampling: mode 1, variant packing, `decode_variant` fix, voxel `.a` | `texture_assets.rs` (`texture_request`), `texture_report.rs`, `scene_texture_table.wgsl`, `voxel/feature/shaders/scene_materials.wgsl`, GPU tests | C, D1a, N1 | D2 |
| **D2** | Per-group anisotropy | `texture_groups.rs`, `texture_assets.rs` (`refresh_group_values`), `materials/api/src/{table,material,shader}.rs`, `materials/component/src/sampler.rs`, `pulsar_settings` Texture Quality page, tests | C, N3 | D1b |
| **E0** | Tile measurement (6.1) | `scene_texture_table.wgsl` (measure branch), `helio_component/src/{texture_tiles.rs (report half), texture_report.rs}`, `ui_log_viewer/src/utils/texture_view.rs`, `components/panels/memory_explorer.rs` | A | B, D1a, D3, C (if the measurement constant lands in A's file after C is done) |
| **E1** | Page cache and tables | section 6.3 files | C, E0 gate, N2, N4 | D1b, D2 |
| **E2** | Tile feedback | section 6.4 files | E1 | none |
| **V** | Verification and docs | `.agents/{TEXTURE_STREAMING_PLAN,MEMORY,SETTINGS,PLUGIN_SYSTEM}.md`, `tools/render_regress` cases | each phase | |

Serial spine: P0, then A with B beside it (and D1a, D3 beside both), then C, then D1b and D2 together, then E1, E2; E0 slots in after A.
Each phase ends with `just render-regress` within tolerance, `cargo test -p one_owner`, clippy of the touched crates, and the
`plugin_pass_lists` check (the preset pass lists before and after).

**Phase A micro-benchmark** (the number the whole design rests on, taken with the new function but the old row-slot semantics, then
again after C with the entries): `materials/tests/texture_table_read_bench.rs` (new, modelled on `texture_feedback_bench.rs`): 1080p,
12 layers and 1 layer, 4 table textures per pixel, GPU ms of the shading draw, median of 12 frames, mean of 6 alternating rounds,
candidates: (1) today's `textureSample(scene_textures[slot])`, (2) `scene_texture_sample` identity handle, (3) with the entry fetch,
(4) with the sampler switch, (5) mode branch for BC5. Report in this file. **If (3) over (1) is more than 5 percent of the shading
pass on the 12-layer scene, stop and revisit 2.2 before C.** (5 percent is tuning.)

## 8. Tests, per item

| Item | CPU | GPU | Measurement |
|---|---|---|---|
| 1 | SceneDB: id alloc/quarantine/generation (a 400-step seeded invariant sequence like the existing one), physical LIFO, `PhysicalSlotsExhausted` before `produce`, journal cursor and resync, entry pack/unpack Rust to WGSL constants agree, `release` then reuse then a stale handle is the fallback; `helio_component`: evict then revive keeps the vid, physical changes, row unchanged; decode of `VACANT_NAMED`; exhaustion finding counts physical slots | `materials/tests/texture_entries.rs` (new): vacate, revive in another physical slot, a drawn pixel reads the right texture every frame; two renderers over one store stay consistent; the demand of an evicted texture is seen; expanded and bindless both (as `texture_feedback.rs` runs both binding modes, with `DEVICE_CREATION` and `PULSAR_REQUIRE_GPU=1`, `gpu-test: ran N, skipped M`) | the phase-A bench; id count 100 000 and 1 000 000 for decode cost; revive latency |
| 2 | see 3.4 | BC5 vs RGBA8 xyz agree; regression normals case | memory by format on the Bistro (the claim about halving is false against BC7) |
| 3 | see 4.2 | sampler classes in one draw | switch cost; expanded compile time at 256 x 6 |
| 4 | see 5.3 | none | resident bytes on/off, one camera path |
| 5 | tile math (tile count, border, page index), allocator LRU, request merge, mip walk-up as a pure function | tiled equals whole within tolerance for a test image, missing pages fall back to the tail, no stall when a page arrives | V0 numbers; page-upload bytes per frame; cost per sample |

Layer and ownership gates every phase: `just arch` cannot run from the agent shell (no python: memory `no-python-on-path`), so a
reviewer reads the `Cargo.toml` changes; `cargo test -p one_owner` (the entry constants are the one copy: the WGSL is generated from
them, no second literal); `scripts/submodule-pins.sh check --strict` after B.

## 9. What breaks for saved projects (nothing may)

- Rows: handles are the same width and are rebuilt from paths at bind time (section 0, point 3). Before B lands, scan every row type
  that holds a texture index for `Serialize`/`Deserialize` (`cables_api::CableDefinitionRow`, `SpriteRow`, `GpuDecal`, the ui_editor
  primitives, `MaterialTextureData`): **(U)** only the materials were read. If any row is saved, a load-time migration rebinds it (the
  owner already rebinds on load), never reading the number.
- Cooked files: `PTX2` stays; normal maps recook once (a new key); the derived cache budget (`derived_cache_mb`) covers it
  (`DISK_USAGE.md`: no new folder is introduced, so no new `disk_budget` entry; **tile caches, if E1 persists any, are a new folder and
  must be declared there first**).
- Settings: new keys have defaults equal to today's behaviour (`texture_demand_predict` false, `<id>_tiled` false, anisotropy
  `INHERIT`), so a project that never opens the page behaves as before; the Texture Quality page lists only live settings (rule 3 of
  the plan: the `tiled` keys appear only after E1 exists).
- Plugins: DLL plugins built against SceneDB 9 are refused (ABI check), rebuilt by `plugin_builder`.

## 10. Risks

1. **Per-sample cost of the entry read** is the design's central uncertainty (U). Mitigation: the phase-A bench is a gate before C.
2. **Expanded path compile time** with the sampler switch (up to 256 x 6 statements) (U). Mitigation: measure in D2; N3.
3. **Physical-slot churn** on devices with 11 slots: the visible set of textures exceeds the table and revives thrash. Hysteresis is a
   tuning number; the structural fix is N2.
4. **Entry buffer consistency** under several renderers: solved by the per-renderer copy driven by the same `update` that sets the views;
   the test is "two renderers over one store".
5. **Quarantine length** versus `readback_ring_depth` up to 16 (a setting): the quarantine is derived from the ring depth by the owner
   at store creation; changing the ring depth at runtime must raise it (never lower it below the current ring).
6. **Many drawers change binding numbers.** Mitigation: the generated declarations in A and the existing per-drawer binding tests; a
   missed hand-written declaration is a pipeline creation error, not silent.
7. **Working-tree churn** (four engineers): phases A and C touch their files; do not start either before they finish and their commits
   land (the user commits).
8. **Texture formats**: `Bc5RgUnorm` support and `view_formats` of BC7 sRGB/linear on D3D12 and Vulkan are assumed (U).
9. **Voxel** reads `.a` and bounds-checks `slot < MATERIAL_TEXTURES`; both must move to `scene_texture_valid` and the spread constant in
   D1b; a missed one reads garbage normals, not a crash.
10. **ABI 10 and a plugin built mid-batch**: B and the three pins move together or not at all (`/bump-deps`).

## 11. AAA comparison

- **Indirection (item 1).** Bindless descriptor tables with a CPU-owned residency and a per-resource handle are how current engines
  decouple asset identity from GPU slots (Unreal's bindless resource tables, Frostbite and Decima's streaming systems as publicly
  described; **(U)** not verified from source). Ours is equivalent in shape and adds a generation check, which stale handles need
  because rows are written by plugins that do not own the textures. It scales with the number of ids (8 bytes each) and with what
  changed (a journal), not with the table size (today's per-frame O(capacity) loop is removed).
- **Feedback.** A compact request list read back a few frames late is the published norm (Unreal's virtual texture feedback; id Tech's
  MegaTexture; Granite). Ours is a dense table first with the compaction pass named and gated by measurement.
- **BC5 normals.** Universal (Unreal's "normal map" compression, Unity's DXT5nm/BC5 per platform). The mean-normal alpha that Toksvig
  uses is the one thing BC5 loses, and engines handle it at cook time by folding variance into roughness (Unreal's composite
  textures): see N1.
- **Per-group anisotropy.** Engines ship a global anisotropy plus per-texture-group filter settings (Unreal's LOD groups carry
  mip bias, filter and a max size; the sampler is chosen per texture by a sampler state index); ours matches with sampler classes.
- **Velocity prediction.** Streaming systems predict with view velocity and a "streaming distance scale" (Unreal's `r.Streaming.*`
  boost and prediction, **(U)**). Ours predicts in mip space because that is the signal the policy owns.
- **Tiled residency.** Software virtual texturing: id Tech 5/6/7 and Unreal's runtime virtual textures; hardware sparse textures
  (Vulkan sparse residency, D3D12 tiled resources with sampler feedback) are not in wgpu (U: our fork not checked). Ours is the
  software design with an opt-in, a whole-level path kept, and a measurement gate.
- **Where ours is not at their level.** A texture with no physical slot cannot be sampled at all on an expanded-path device (they
  would stream into one virtual-texture cache, which is item 5 for those devices only if the user wants it: N2).

## 12. Needs the user (architectural trade-offs found; options and cost, none chosen)

**N1. What happens to the mean-normal length (specular anti-aliasing) when normals are BC5, and the memory claim.**
BC5 and BC7 are both 16 bytes per 4x4 block: the claim "BC5 halves normal-map memory" (follow-up plan G6.2) is wrong against BC7
(it halves against nothing; it is 4x against RGBA8). BC5's benefit is quality. Its cost is that the alpha channel, which carries the
mean normal length per mip and drives `specular_aa_roughness` (materials) and `normal_map_roughness` (voxel), does not exist.
Options: (a) BC5 and a constant spread of 1: shimmer on distant, bumpy normal maps returns (the geometric-normal term of the shader
remains); no extra memory. (b) BC5 plus a per-mip average spread table per texture (15 floats in the entry payload or a side buffer):
keeps a uniform roughness correction per level, loses per-texel variation; small cost, one more read per normal sample. (c) Fold the
variance into the paired roughness map's mips at cook time: needs the normal/roughness pairing, which is material (kind) knowledge, so
a cook step owned by the materials plugin and a cross-texture cook dependency; best quality, most work. (d) Keep BC7 with alpha for the
normal group and BC5 only where the user opts in per group (`normal_format`): no loss, no saving, a second normal format in the product.
Cost of the decision: (a) is free and visibly different, (b) is days, (c) is weeks and touches the cook key, (d) keeps the status quo.

**N2. What devices without binding arrays get (11 to 256 textures per frame).** Item 1 does not raise the number of textures sampled
in one frame there (2.7). Options: (a) accept: the rest draw white, as today (with an explicit Problems finding). (b) A floor atlas: a
`texture_2d_array` holding every texture's coarse tier (128 texels BC7 with mips is about 22 KB; 20 000 textures about 440 MB) read by
the one function when a texture has no physical slot: removes the white, adds a permanent memory floor and a third read path.
(c) Make tiled residency (item 5) the only path on those devices (one cache binding for all textures): fixes the limit, but turns an
opt-in into a forced mode there and needs E1 before those devices work well. (d) Declare them unsupported for textured scenes
(product decision, `G5.3`).

**N3. Anisotropy by sampler (confirmed) versus by gradient conditioning, and the expanded path's size.** A per-texture sampler needs a
`switch` over six samplers inside (on the expanded path) a `switch` over up to 256 textures: compile cost (U). An alternative that
needs **no** sampler choice: one 16x sampler and the shader widens the minor gradient axis so the ratio never exceeds the group's N
(the hardware then takes at most N probes), done in the one function; cost: a few ALU, texture-size dependent, and it matches the
hardware's own limit only approximately (the spec leaves anisotropic filtering implementation-defined). Options: (a) samplers as
confirmed, accepting the compile cost; (b) samplers on bindless and gradient conditioning on the expanded path (two mechanisms: against
the no-dual-mode rule); (c) gradient conditioning everywhere (drops "each slot names its sampler"); (d) samplers, but classes limited
to {default, 1, 4, 16} on expanded devices.

**N4. Anisotropy on tiled textures.** The 4 texel page border caps the footprint a page can serve; a tiled group's anisotropy above the
cap is lowered silently. Options: (a) cap and say so in the setting text; (b) a larger border (8: 144 x 144 pages, +24 percent page
memory, higher cap); (c) tiled groups do not take per-group anisotropy.

**N5. The physical table cap (4096) now that ids are decoupled.** Options: (a) keep 4096 (known cost bound, no change); (b) follow the
device limit (can exceed 100 000 on some Vulkan drivers; the per-pass wgpu validation and bind-group cost grows with the live prefix,
`helio-core/src/lib.rs` 223-235); (c) a setting. Not needed for correctness; raising it removes physical-slot pressure on large worlds
at a CPU cost per pass that the plan's P1 measurements do not cover.

**N6. Generation width.** The handle has 8 bits of generation (a stale row is caught unless the id was reused 256 times since it was
written) and 24 bits of id. Options: (a) as designed; (b) 20 bits of id (1 million) and 12 bits of generation; (c) a 64-bit handle:
every row of every kind widens (the cables, sprites, decals, ui_editor and material ABIs): large. Typical rows are rewritten when a
texture rebinds, so (a) is probably enough; a project with more than a million textures does not exist in our target.

**N7. One more input to the policy (item 4 as designed uses the demand trend, not the camera).** If the user wants *camera*
prediction specifically, the only available route is to extrapolate the **view** for the feedback pass (draw the visibility with a
view moved along the camera velocity): a second visibility determination per frame at the feedback resolution, i.e. a second view,
which the Helio skill lists as a red flag unless the content really needs its own image. Cost: roughly one more low-resolution
feedback pass (0.04 to 0.06 ms plus geometry, from the plan's measurements) and a camera velocity feed into the renderer. Options:
(a) the mip-trend predictor as designed (cheap, covers object motion, cannot see a turn before it happens); (b) (a) plus the
extrapolated view for camera turns; (c) camera prediction only.

## 13. Not verified (everything above marked U, collected)

- Per-sample cost of the entry read, `textureSampleGrad` against `textureSample` on Intel and Apple, the expanded compile time.
- Whether the table and the saved rows persist any slot for kinds other than materials.
- Whether `Cargo.lock` pins an `intel_tex_2` with `bc5` (0.5.0 has it in the registry), `Bc5RgUnorm` and BC7 `view_formats` on every
  backend, and whether wgpu covers `binding_array<sampler>` (the design avoids it).
- Ranged reads of `derive_cached` (for tile slicing), hardware sparse support in our wgpu fork.
- The declared size (`binding_array<.., 256>`) in drawer WGSL against the layout count 4096: how the drawers reconcile them was not read.
- The Bistro project's path; it is named in `.agents/GAMEPLAY.md` but not located.
- Browser (baseline WebGPU) behaviour: nothing was run in a browser.
- The state of `texture_assets.rs` after the other engineer's edit (it is duplicated now).
- I did not run `just arch`, any build or any test (not allowed in this task; no python on PATH for `just arch`).

## 14. Report section for phase engineers

Each phase's report ends with **Design** (what, where, why there), **AAA comparison** (section 11 extended with the measured
numbers), **Deleted** (named: section 1, 2.4, 3, 4), **Verified** (gates and benches run, and what was not).

## 15. As built: phase B (SceneDB, 2026-12-02; ABI 9 to 10)

Repository `crates/external/scenedb` (branch `texture-streaming`, not committed). Everything in section 2.3 is built; where the
build differs from the design, the difference is listed here.

- **`scenedb_api/src/gpu/texture_entry.rs` (new):** the one copy of the handle and the entry layout (`pack_handle`, `handle_id`,
  `handle_generation`, `NONE_HANDLE`, `MAX_TEXTURE_IDS`, `TextureEntry::{pack, unpack}`, mode and sampler-class constants,
  `sampler_class_for_anisotropy`, `wgsl_constants()` which a shader snippet includes instead of retyping the numbers).
- **`TextureStore` (`gpu/assets.rs` in both crates):** ids and physical slots are separate. A handle names an id (24 bits) and a
  generation (8). Per id an entry (two words) the renderer copies; per physical slot the bound texture. `register*`, `register_shared`
  and a finished staged upload take an id and a physical slot; `vacate` frees the physical slot at once and keeps the id; `replace` on
  a vacated id is the revive (a physical slot is taken, maybe another); `unregister` bumps the generation and puts the id in a
  quarantine (`set_id_quarantine`, default 8 `advance_uploads` calls). `set_sampler`, `set_mode`, `set_payload` write the entry with
  no texture work. `changes_since(cursor, &mut Vec<TextureChange>)` is the bounded journal (65 536 ops; a reader further behind, or a
  new one with `TextureCursor::NEW`, gets one `Resync`).
- **Differences from 2.3:** (1) a physical slot is taken when an upload is *staged* (the entry shows none until the texture is
  whole), not at completion, so a finished upload can never find the table full and nothing is silently dropped; the slot is held
  for the upload's duration. (2) The journal records which ids and slots changed, not the textures: the texture is read when the
  journal is, so a journal entry never keeps an evicted texture's video memory alive. (3) `version()` is a plain read of the journal
  head under the store's lock (no atomic: the store is behind a lock already). (4) Physical slot 0 is always reserved (an entry's
  physical 0 means "no texture"), so `TextureStore::new(n)` binds `n - 1` textures. (5) `replace`, `register_shared` and
  `register_mips_staged` take the texture's `first_level` (the entry carries it); `register` and `register_mips` are level 0.
  (6) `shared_textures` returns `PhysicalSlotsExhausted` from `begin` before the owner's `produce` runs (P2-5 is closed for the
  physical table).
- **Tests:** `gpu_texture_ids.rs` (new: ids, quarantine, generations, evict and revive, staged revive, entry writes, journal, resync,
  300 000 ids over 7 physical slots, a seeded 2 000-step sequence against a model, the WGSL constants decoded by a compute shader),
  new cases in `gpu_shared_textures.rs`, the changed ones in `gpu_assets.rs`, `gpu_texture_staged.rs`, `gpu_texture_mips.rs`.

## 16. As built: phase A (materials api and every reader, 2026-12-02; no behaviour change at the default)

- **The one read.** `plugins/vendor/materials/api/shaders/scene_texture_table.wgsl` (`SCENE_TEXTURE_TABLE_SNIPPET`, marker `scene_texture_table`, used with `texture_demand`): `scene_texture_sample(handle, uv)`, `scene_texture_sample_level(handle, uv, level)`, `scene_texture_sample_grad(handle, uv, dx, dy)` (each reads and notes the demand), `scene_texture_extent(handle) -> vec2<u32>`, `scene_texture_valid(handle) -> bool` (`handle < SCENE_TEXTURE_CAPACITY`), and the unnoting `scene_texture_read`, `_read_level`, `_read_grad` (for a stage that shares a module with a recording stage: the voxel terrain). Four one-statement functions (`scene_texture_read*`, `scene_texture_extent`) are the only text that names `scene_textures`.
- **The one generator.** `MaterialBindingConfig::lower_scene_texture_table(src)` (`api/src/scene_table.rs`): replaces the directives `//!declare scene_texture_table(group, first)`, `texture_demand(group, first)`, `texture_demand_at(group, binding)`, `texture_feedback(group, first)` and `texture_feedback_params(group, binding)` with their declarations at the bindings the layout helpers give, and on a device without binding arrays rewrites the four statements into `switch`es. `RadiantTemplate::compose` takes the `MaterialBindingConfig` and calls it; `without_texture_demand` drops the recording directives. The struct `TextureFeedbackParams` has one WGSL copy (`texture_feedback_params.wgsl`), emitted with its declaration.
- **Readers.** Materials (`sample_texture`, `material_graph_sample*` as calls of the one read), meshes gbuffer, depth material, forward, transparent, rays, vg-shade, voxel, sprites, decals, cables, ui_editor, the virtual geometry's alpha masks, the materials' preview program, and the compute `explicit_gradients` lowering (now `explicit_gradients(src, bindless)`).
- **Deleted.** `apply_webgpu_material_bindings`, `apply_webgpu_decal_bindings`, `RadiantTemplate::apply_webgpu_fixups`, `expand_texture_table` and its switch builders, `past_textures`, `texture_demand_extent`, `bind_graph_texture_samplers`, ui_editor's `expanded_image_read`, the `vga_*` table code, hand-written table and demand declarations in every kind, the `256>` placeholder rewrites, `feedback::{fragment_constants, viewport, note_drawn}`.
- **Benchmark** (`tests/texture_table_read_bench.rs`): see A-8 of the Issues log in `TEXTURE_STREAMING_PLAN.md`. The phase C gate is met on the overdraw scene (+2.49 percent); on the prepass scene the entry fetch is one timestamp tick (5 percent, unresolvable); the D2 sampler switch is +21 percent and must be redesigned (a gradient-conditioned single sampler, N3 (c), or classes limited to the default and one more) before D2.

## 17. As built: phase C (integration, 2026-12-02; SceneDB ABI 10 consumed)

Repositories: Pulsar-Native (`helio_component`, `engine_backend`, `ui_log_viewer`, `plugins/installed`), `plugins/vendor/materials`
(and the minimal edits listed in the Issues log, C-12), `crates/external/scenedb` (alias removal and fixes only), `crates/renderer/helio`
(the two manifests' SceneDB rev). Nothing is committed.

- **The read.** `scene_texture_table.wgsl`: `scene_texture_entry(handle)` is the one place that turns a handle into a physical slot: the
  entry of the handle's id (`scene_texture_entries`, a read-only storage buffer of two words an id, declared by the same generator at
  `MaterialBindingConfig::entries_binding`, after the textures), its generation compared with the handle's, the physical slot
  checked against the table. A branchless fetch (`select`, a clamped index), so a read stays in uniform control flow. An id with no
  physical slot, a handle of another generation, an id past the entries and `NONE` all read slot 0, the white fallback. The four
  statements that name `scene_textures` are `scene_texture_slot_*` (the physical slot), which the expanded lowering still turns into a
  `switch` (now on the physical slot). `scene_texture_valid(handle)` is "the id exists in the entry table" (an evicted or released texture
  is valid and reads white, as an empty slot always did). The handle and entry constants are SceneDB's `texture_entry::wgsl_constants()`,
  emitted by the generator: no second copy of the layout.
- **The entry buffer, per renderer, from the journal.** `MaterialTextureTable::sync(device, queue, &store)` (called by the materials
  feature each frame): one comparison of `TextureStore::version()` when nothing changed (no allocation, no write: asserted), else
  `changes_since`: one `write_buffer` per run of consecutive changed ids, the views of the changed physical slots replaced (bindings
  refreshed once per sync, not per slot). A new table, or one the journal outran, resyncs (one write of every entry, every physical slot).
  The entry and demand buffers hold a power of two of ids (1 024 to start, doubling; capped at what the device's storage binding holds,
  with a log line, and a handle past the cap reads the fallback). `sync_stats()` counts syncs, resyncs, writes, entries and slots.
- **Bindings.** `MaterialBindingConfig::binding_count` is one more (3 bindless, `2 + max_textures` expanded); `demand_binding` and the
  feedback bindings follow from it. `append_bind_group_entries` takes the entry buffer (`MaterialTextureBindings::entries`); a host with
  no store (a test, the graph preview) binds `create_identity_entries(device, n)` (id `i` is slot `i`). The voxel terrain's shore fields
  moved from binding 4 to 5 (`SHORE_FIELDS_BINDING`, tested against the table).
- **Demand by id, absolute.** `texture_demand[id]` (the buffer is as long as the entry buffer, published to the port again when it
  grows). The word is `floor(level) + first_level + BIAS`, `first_level` from the entry; a named id with no physical slot writes
  `TEXTURE_DEMAND_VACANT_NAMED` (`0xFFFFFFFE`); a stale handle and id 0 write nothing. The host (`engine_backend::scene::texture_demand_feedback`) copies
  the buffer straight into the readback ring (no staging copy, no tag, no snapshot of what each slot held: `SlotState`, `slot_states`,
  `slot_generation`, `bump_generation`, the per-slot generation maps, `InFlight`, `pending`, `now`, `spare` are deleted) and decodes
  `(id, level)`; `DemandEntry` is `{ id, needed_mip }`. An evicted texture is revived by its demand, which arrives by id.
- **The quarantine is the owner's.** A word is attributed to an id, so a released id must not name another texture while a word of the old
  one can still be read: the materials plugin raises the store's `set_id_quarantine` to `period + ring depth + 4` frames when its feedback
  settings are read (`raise_id_quarantine`, only ever raised). See C-7 for what it does not cover.
- **Physical-slot pressure.** `evict_unseen` runs under either pressure: the texture budget (as before) or the physical table at
  `streaming.texture_slots_warn_percent` (`physical_pressure`); candidates are coldest first and it stops when the table is under the line again.
  The Problems finding and the report count physical slots in use against capacity, and ids beside them (`TextureStore::ids_in_use`).
  `TextureRow` has `id`, `physical` and `store_count`; the Memory Explorer prints `id @physical`.
- **Saved projects.** Checked every type that stores a texture slot or handle (a scan of `Serialize` types against the row fields in every
  plugin and `helio_component`): none persists one. The slot fields are Pod GPU rows (`GpuMaterial`, `MaterialRow`, `CableDefinitionRow`,
  `SpriteRow`, `DecalRow`, the ui and voxel rows) filled by the owner's bind from asset paths, and `to_row`/`gpu_row` parameters. Nothing in a saved file changes meaning.
- **ABI.** SceneDB `ABI_VERSION` 10 (phase B): a plugin DLL built against 9 is refused at load (`scenedb_impl/src/runtime.rs`), not run;
  rebuild with `cargo run -p plugin_builder`. The Helio manifests name SceneDB `e9931d3` (below).
- **Numbers.** `tests/texture_table_read_bench.rs` against the real function (RTX 4090, Vulkan, 1080p, four textures a pixel, mean of 8 round medians of 12 frames; candidate 1 is the open-coded read, 2 the shared read with the entry fetch): 12 layers, every layer shaded, 0.1706 ms to 0.1756 ms = +2.93 percent (gate 5 percent: met; phase A measured +2.49 for the identity fetch); the engine's shape (a prepass, the visible layer shaded) 0.0206 ms to 0.0215 ms = +4.43 percent, one timestamp tick of 0.0009 ms; one layer +5.06 percent, one tick. The sampler switch (D2) +21.5 percent, the mode branch +4.3 percent: as phase A said, D2 needs its redesign. A sync of an unchanged store: one comparison (asserted: 1 000 syncs add nothing to `sync_stats`); six changed entries in four writes; 300 000 ids registered and synced incrementally in about 35 ms with one resync and fewer than 2 000 writes.
- **Tests added** (`plugins/vendor/materials/tests/texture_entries.rs`, both binding modes each, a GPU compute reader over the real table and a real `TextureStore`): `a_stale_handle_reads_the_fallback_never_another_texture`; `an_evicted_texture_comes_back_under_the_same_handle_in_another_physical_slot` (40 evict/revive rotations over a full table of 7 slots, every handle read every cycle); `three_hundred_thousand_ids_over_a_few_physical_slots_all_read_their_own_entry`; `the_journal_drives_the_entry_buffer_with_the_changes_only_and_an_idle_frame_writes_nothing`; `demand_is_by_virtual_id_and_absolute` (vacant word, absolute level plus first level, stale writes nothing, the host decode). In `helio_component`: the evict-and-revive test now asserts the revive by id with the same handle, ids kept and physical slots given back; `decode_demand` has its own cases in `engine_backend`.
- **Not run:** `just arch` (no python on this shell), `scripts/submodule-pins.sh check --strict`, a browser or a baseline-WebGPU device, `just render-regress`, the expanded path on a device with fewer than 16 sampled textures (the expanded mode ran on this adapter, which has plenty).
