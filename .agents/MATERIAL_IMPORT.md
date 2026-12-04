# Material graphs from imported models

## Material graph textures

A material graph samples as many textures as it likes. Each graph material's
textures are a list of texture table slots, in the graph's own order
(`materials_component::graph::texture_assets`), stored in the interned
variable-length pool `material_graph_textures`
(`helio_mats::MATERIAL_GRAPH_TEXTURES`). The material's texture data holds the
list's offset (`MaterialTextureData::graph_textures`), and the texture table's
bind group carries the pool after the entry buffer
(`//!declare scene_texture_table` emits `material_graph_texture(list, ordinal)`).

The material row's five role fields are not the graph's storage. They hold only
textures that really play a role (`materials_component::graph::role_textures`:
base colour or the cut-out mask, normal, packed roughness and metalness,
emissive, occlusion), for readers that do not run the graph: depth and shadow
cut-out, ray and GI surface evaluation, debug views.

## Coverage

The graph decides how its material covers; the alpha of the mesh slot's
imported surface does not stack on it.

| Graph output | Row |
|---|---|
| `opacity_mask` fed by a texture's alpha | cut out under the `alpha_cutoff` property (0.5 without) |
| constant `opacity` below 1, or the `blend` property | blended, transparent-only, alpha = that opacity |
| neither | opaque |

## What the importer writes

- **glTF and GLB** state their materials completely: each surface carries its
  constants (`plugin_editor_api::SourceFactors`) and alpha mode, no images are
  guessed from file names, factors multiply their images (`color_tint`,
  `multiply`) or fill the pins without one, `BLEND` becomes the `blend`
  property with the factor's alpha as opacity, `MASK` a cut-out at the file's
  cutoff, `OPAQUE` ignores texture alpha. A
  `BLEND` surface with factor alpha 1 whose base colour is a stencil (solid
  parts, more clear texels than partial ones: foliage) is imported as a cut-out
  at 0.5. A surface with no image still gets its material.
- **Other formats** (FBX, OBJ) fill missing roles from images named after the
  material or model; a packed roughness and metalness map counts as both. A
  base colour with holes in its alpha is imported as a cut-out.
- A source split into several meshes gets **one material per source
  material**, named `<model>_<material>.material`, assigned to every mesh slot
  that draws it (`asset_import` runs companions once per source).

## Not imported

- Images read from a second UV set are read from set 0 (`MaterialInput`).
- Normal scale and occlusion strength.
- The transparent drawer does not run the graph: a blended material draws the
  row's tint and base colour texture.
