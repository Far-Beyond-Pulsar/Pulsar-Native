# Texture streaming

How the engine decides how much of each texture is in video memory, and how a shader reads it. This describes what is
built. The settings and their defaults are in [SETTINGS.md](SETTINGS.md) ("Texture Quality", "Texture streaming
settings"); memory in general is in [MEMORY.md](MEMORY.md); loading is in [LEVEL_LOADING.md](LEVEL_LOADING.md).

In one paragraph: a texture is cooked once with all its mips. It loads small first. The frame's **feedback pass** records
which mip each visible texture needs, the host grows or drops the texture to that, and a **budget** caps how fine any of
them may be. Material rows hold a stable **handle**, so none of this touches a material. A group of textures can instead
be held as **tiles**, of which only the visible ones are in memory.

## Rules

- The kernel knows no kind. SceneDB keeps textures and ranges of mips and knows no component. The policy is in
  `helio_component`. What reads a texture belongs to the plugin that draws.
- One read function, one path. A kind never samples the table itself.
- No built-in limit on how many textures a scene has, and nothing that works only on strong devices.
- A setting that does nothing is removed.
- **Ask the owner before an architectural trade-off** here: breaking the layering or the single read path, or lowering
  what the engine can do. Tuning numbers are chosen from measurements and reported.

## From file to shader

| Step | Where |
|---|---|
| **Cook**: BC7 with mips; BC5 for normal maps only in groups that ask for it; RGBA8 where the device has no BC | `helio_component/src/cooked_texture.rs` |
| **Hold**: `TextureStore` gives an id and, while the texture has video memory, a slot in the bound table | SceneDB `gpu/assets.rs`, `gpu/shared_textures` |
| **Name**: a row holds a handle: 24 bits of id and 8 of generation. A handle of a released texture reads white, never another texture | SceneDB `scenedb_api/src/gpu/texture_entry.rs` |
| **Publish**: each renderer keeps a buffer with one entry per id (slot, first mip, sampler class, mode), updated from the store's change journal | materials plugin, `MaterialTextureTable::sync` |
| **Read**: `scene_texture_sample*` look the entry up and sample | materials plugin, `api/shaders/scene_texture_table.wgsl` |

- Slot 0 is the white fallback. An id is not scarce; slots are (4096 at most on a desktop, 11 on the weakest devices).
- One device texture is shared by every scene that shows it.
- A device without binding arrays gets the same source with the table statements turned into `switch`es
  (`MaterialBindingConfig::lower_scene_texture_table`).
- BC5 takes the same memory as BC7. It is more exact on real normal maps and has no channel for the roughness spread, so
  it is a choice per group (`<group>_normal_format`).
- A changed handle layout or store function is a SceneDB ABI change: plugin libraries built before it are refused until
  they are rebuilt.

## How much of it: budget and demand

Code: `helio_component/src/{texture_detail,texture_assets,texture_demand}.rs`.

**The budget sets the finest mip anything may hold.** One bias for the whole process follows the *full* size of all
textures against `streaming.texture_vram_budget_mb` (3072 MB, 0 for none). It rises when the total passes 100 % and falls
below 85 %. It uses the full size, not what is in memory now: otherwise what demand just freed would make it rise again,
and the two would fight. It is balanced again when a texture is published, when a setting changes, and within about 250 ms of
textures being released.

**Demand lowers memory below that, never above it.** The wanted mip is one finer than the measured one, between the
budget's limit and the small first version. Finer is loaded at once. Coarser is dropped only after 4 s without a request.
A texture nobody measured keeps the budget's mip, so a project without feedback behaves as if there were none.

- Several scenes: the finest any of them needs wins.
- Time is counted only while measurements arrive, so a hidden viewport freezes demand instead of blurring the scene.
- A change of range swaps a new texture in under the same handle. Mips already there are copied on the GPU.
- `reconcile_detail` applies a few changes a frame, within the frame's asset and upload budgets.

**Eviction.** A texture that was seen and then not seen for `texture_evict_unseen_seconds` gives back its memory and its
slot when the budget or the slot table is under pressure, coldest first. Its id stays, so a view that names it again gets it
back without touching any material.

**A changed size is a reload.** `max_size` is part of the cook, so a changed preset, override or group goes through
`texture_groups::StaleCursor` and the normal loading budget.

## Measuring demand: the feedback pass

A shader that writes to a buffer can't have hidden pixels rejected early, which made measuring in the shading pass cost
1.4 ms. So shading passes record nothing. Each kind that shades in a fragment stage has a **feedback pass**
(`Slot::Feedback`): the same culled draws and materials at a quarter of the resolution on each axis, with no colour
target, and only for surfaces that the frame's depth says are visible. Compute readers (ray hits, virtual geometry's
shading, the voxel terrain) record directly.

- Each pixel stands for one texel of its 4 x 4 block, and the texel moves every run, so all are covered in 17 runs.
- By default each run draws a quarter of the visible instances (`share`), so all are measured within 85 runs.
- The buffer has one word per texture id. It is read back a few frames later, never waited for.
- Cut-outs ask for what they might show, which can be too much and never too little.
- Contract and helpers: the materials plugin's `api` (`feedback.rs`, `texture_demand.wgsl`, `texture_feedback.wgsl`).

Not measured, on purpose: what only a reflection, a bounced ray or a capture view reads, and frames with both eyes in one
image. A headset session draws each eye with its own renderer, and both measure.

**Prediction** (`streaming.texture_demand_prediction`, off) asks for finer mips ahead of time, from the trend of the
measured level. The modes that use an extrapolated view have the setting and the function (`submit_predicted`), but nothing
feeds them yet, so they do what the trend does.

**Anisotropy.** One sampler reads every texture. `texture_sampling.anisotropy_method = gradient` honours a limit per group
(`<group>_anisotropy`) and costs 63 to 83 % more on a pass that does nothing but read textures, so `global` is the default.
Demand ignores anisotropy unless `texture_sampling.anisotropic_demand` is on.

## Tiles

`texture_quality.<group>_residency = tiled` holds a group as 128-texel tiles. A device without binding arrays holds every
texture that way if it can, because there the limit is the number of textures a draw can bind.

- One pool of pages per device (`streaming.texture_tiled_pool_mb`, 64 MB, at most one texture atlas) and one page table.
  Together they take two slots, however many textures are tiled. Code: SceneDB `gpu/tile_pool.rs`,
  `helio_component/src/texture_tiles.rs`.
- All mips of 64 texels and less are in one page that never leaves, so a missing tile shows a blurred texture, not a hole.
- The feedback pass also names tiles. The texture tile thread (`texture_tile_loader`) reads them from the cooked file by
  byte range, and the frame uploads what arrived within its budget.
- The tiled read is compiled into a shader only where a project or device needs it, because having it there at all makes
  every texture read about 30 % slower. Changing the setting therefore applies when the renderer is built again.
- A texture stays whole when its sides are not powers of two or it is longer than 16 to 1. Anisotropy is limited to 4x.
  Normal maps are BC7.

## Seeing what it does

- The Memory Explorer's Textures view lists each texture's mips, bytes, id and slot, and the tile pool's counts.
- The Problems panel reports a full slot table, textures held below full detail, files that can't be read, and override
  files that aren't used.
- `cargo test --release -p materials_plugin --test texture_feedback_bench` and `--test texture_table_read_bench` measure
  the costs below.

## Measured

RTX 4090, Vulkan, 1080p, December 2026, unless it says otherwise.

| What | Result |
|---|---|
| Feedback pass | about 0.04 to 0.06 ms plus drawing the geometry again: 12 layers of overdraw 0.057 ms (recording in the shading pass: 1.47), 2.1 million tiny triangles +0.56 ms before `share` existed |
| Looking the entry up, per read | +2.9 % on a pass that only reads textures; the BC5 check another 3 to 4 % |
| Bistro street, 565 textures, feedback on against off | 1.3 to 1.4 GB in memory against 2.06 GB. No frame time difference could be told from the noise; the worst 1 % of frames were longer |
| Tiles against whole mips, same street, in a model | 48 to 81 % less, which is 80 to 100 MB at 1080p and about 170 to 210 MB at 4K. One project only |
| Tiled read against whole read | equal to the exact blend of the two mips; up to 0.24 off the driver's own sharper blend between mips |

## Open

**Known gaps**

- The tile pool isn't counted in the texture budget.
- No component gives back its claim on a larger texture group when it is removed (`release_texture_claim` has no caller),
  so the size doesn't fall back.
- Each plugin library has its own copy of the registry in `helio_component`. Textures bound from inside a library are
  balanced only by that copy.
- Growing a texture cooks the whole requested range again if its cooked form was dropped.
- Kinds that don't read `FeedbackLayout` measure wrongly when `resolution_divisor` isn't 4 (they log it once).
- Surfaces under water or another overlay count as visible, so their textures are finer than needed.
- Opening a tiled texture's cooked file still happens on the frame thread.

**Never run**

- A browser, a device without binding arrays, a GPU that isn't NVIDIA, and the default-path benchmark after tiles were added.
- The memory cost of prediction and of anisotropic demand.

**For the owner to decide**

- Whether tiles are judged by this one street, or a second scene with 4K and 8K textures is measured first.
- Whether SceneDB's older tier engine is removed: the engine configures it and nothing uses it.
- Whether the colour error of tiles (the sRGB curve is applied after filtering, up to 0.08 between two coarse mips) is
  worth a second view of the atlas.
