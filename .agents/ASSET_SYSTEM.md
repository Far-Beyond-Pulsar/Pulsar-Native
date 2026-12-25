# One asset system: handles, processing and GPU residency

A component names an asset and holds only its handle. SceneDB loads it, runs
the owner's processor, shares the result in memory and on the GPU, and lets it
go when nothing uses it. This is SceneDB's asset layer (`pulsar_scenedb::assets`):
per-world reference counts, worker loads, tiers, priorities, budgets, reload, the
payload cache budget, `Residency<T>` (CPU forms) and `derive_cached` (disk).

## Rules

1. **Components never load, encode or upload.** They store an `AssetId`.
2. **SceneDB is type agnostic.** It runs what an owner registers. It never
   packs or decodes buffer data; the writer and reader of that data own its
   layout, and a shader still reads a plain buffer.
3. **One source, several GPU forms.** A GPU form is keyed by the asset and the
   *variant* the owner asks for (for an image: its use). The asset id stays the
   same.
4. **An asset may need assets** (a material its textures). Those are
   references like a component's: loaded, shared, reloaded and released by the
   same rules. No loader decodes another asset itself, and no plugin keeps a
   reverse map of who uses what.
5. **Lifetime follows use.** A GPU form no live asset or component needs is
   released. **Whoever keeps a slot must reference the asset it came from.**

Not part of the model: images compiled into the binary (icons, the UV grid,
the moon map), editor-only previews and viewers, and render targets and
simulation buffers. They are not project assets shared between components.

## GPU textures

`pulsar_scenedb::gpu::shared_textures` (`acquire`, `holds`, `release`,
`TextureRequest`, `TextureImage`) is one table of GPU textures keyed by
(texture store, asset, variant), shared per device and, because it lives in the
asset registries, by every plugin library. `helio_component` supplies the
processor: format choice, cooking and the detail bias (`TEXTURE_STREAMING.md`).
Mesh geometry's GPU sharing is the interned pool, keyed by content.

## Assets that need assets

`register_composer(kind, dependencies, compose)`. The world holds what a
payload needs as references, loads it like any asset, and composes the parent
on a loader thread once each need has loaded or failed, again whenever one
changes. A parent is `complete` when its needs are. Needs rank for loading as
what needs them does; a cycle fails; dropping a cached parent releases what it
held. `compose_asset_now` is the same outside a world.

The step is the *owner's*, so a need does not name a GPU form: a material's
compose step prepares each texture for the use the graph makes of it
(`LoadedTexture::prepare`). `needed_texture` and `collect_texture` note the uses
each file is wanted for, so the texture loader does not encode forms nobody
wants. That note is only a saving: whoever binds prepares what is missing.

Materials (`AssetLoaderRegistration::compose`): the loader reads the graph and
names its textures; it decodes none. Textures load coarse first, so a material
shows and then sharpens. Each texture's GPU copy follows the texture's version,
not the material's: one sharpening re-uploads only itself, and a component and a
material showing one file share one slot.

## Release

An asset is in use while a component references it or an asset in use needs it.
After `set_asset_release_delay` pumps (120) out of use, the world's texture store
gives back its slots (`shared_textures::release`).

## Readers that stay outside, and why

| Reader | Why |
|---|---|
| `materials/component/src/preview_program.rs` | The material editor's preview; editor-only |
| `meshes/snapshot/src/renderer.rs` | The offline snapshot tool |
| `sky/feature/src/sky_texture.rs` | One panorama owned and streamed by the renderer feature, shared by no components. Moving it means the sky component naming a panorama asset whose GPU form is its float mip chain |

## Open

- No setting or per-component option: the release delay is fixed at 120
  pumps, the texture format and quality follow the device, and no component
  can ask for its own.
- `resolve_slot_material` (meshes, for drawing outside a world's instances)
  can take texture slots in a world's store without a reference. If the same
  file was also referenced in that world and then fell out of use, the slot is
  given back under it.
- A texture wanted by a second use only after it loaded is encoded for it by
  whoever composes or binds, which for a component is the frame thread.
- A material composes again for each need that sharpens: a graph of five
  textures rebinds its users up to five more times while loading.
- No measurement of load time or video memory with coarse-first materials.
