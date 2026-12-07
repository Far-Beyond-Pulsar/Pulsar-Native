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
- glTF `doubleSided`: no material row carries it (`FLAG_DOUBLE_SIDED` is set nowhere), so the G-buffer
  culls the back of two-sided panes and leaves; the transparent drawer draws both sides.

## Glass (specular transmission)

A graph is glass when its output sets `specular_transmission` (0 to 1, glTF `KHR_materials_transmission`).
Its other glass properties: `ior` (1.5), `thickness` (mesh units; 0 a thin wall), `attenuation_color` and
`attenuation_distance` (`KHR_materials_volume`; none: clear), `specular_transmission_texture` (a texture
whose red scales the share by texel). None is a shader pin: other graphs compile as they did.

- The importer writes them from the glTF extensions (`gltf_extras`, the companion's `add_coverage`), with
  `blend` and the source's own opacity (alpha 1 for opaque glass). The transmission texture is an image of
  role `SourceImageRole::Transmission`. The volume's absorption is no longer baked into the base colour.
- The row carries it (`helio_mats::MaterialGlass`, `FLAG_SPECULAR_TRANSMISSION`, `class_params[1..3]`,
  the IOR in `roughness_metallic[2]`): `material_glass` in WGSL. A texel's share comes from the graph
  (`material_graph_transmission`).
- The transparent drawer (`helio-pass-transparent`) runs the material's own template and graph and draws
  glass refracted, tinted and absorbed over the opaque scene (see `.agents/RENDER_GRAPH.md`, Transparency).
- The traced scene traces glass as sheets: probe and reflection rays pass it, shadow rays and the sun are
  tinted (`MaterialGlass::shadow_transmittance`); `transparency.opaque_shadows` makes it stop the sun.
- Not imported: the thickness texture (the drawer measures the body's thickness from its back faces), the
  transmission texture's UV transform and UV set.

## Thin surfaces that let light through (foliage translucency)

A material graph says it is a thin two-sided surface (a leaf) with the output
node's `transmission` property, 0 to 1 (`materials_component::graph::TRANSMISSION`):
the share of the light on one side that leaves the other, tinted by the base
colour. It is a property like `blend` and `alpha_cutoff`, not a shader pin, so
a graph without it compiles to the source it always did (its pipelines and
its mesh's cached impostor atlases stay valid) and nothing about it changes.
There is no editor field for it: an importer or the saved graph
(`shader_graph_save.json`, the output node's `properties`) sets it.

Where it goes:

- The graph's override body becomes the frame's two-sided surface
  (`SURFACE_FLAG_TWO_SIDED`, `subsurface_color = albedo * share`;
  `helio_mats::radiant::GRAPH_TRANSMISSION_BODY`), so the deferred lighting
  lights the back of the leaf with each light's own shadow and the BSDF's
  through lobe (`surface_bsdf.wgsl`: Lambert on the far side).
- The row carries the share (`class_params.x`) with `FLAG_TRANSMISSIVE`
  (`1 << 12`), which `material_transmission` reads for every reader that
  cannot run the graph: a ray's hit, the voxel drawer, and the impostor
  bake, whose atlas keeps the share in the fourth channel it already had
  (`BakeResult.transmission`). A transmitting graph's atlas has another
  identity, so it is baked again once.
- The forward-scatter (view-dependent) lobe of other engines' foliage is not
  built: the lobe stays Lambert, as the energy test requires.

What the importer writes: nothing yet. glTF carries no thickness, and a rule
from the alpha stencil alone would turn every cut-out texture (fences, chain
link) into a leaf, so a project sets the property on the materials that are
foliage.

## Surface response in a graph

- A graph's `normal_map` node decodes on the mesh's tangent frame (`material_graph_normal_map`,
  `material_surface.wgsl`), the same decode as a material's own normal map, in every stage (raster, virtual
  geometry's shade, impostor bake, ray hits). PSGC's derivative-frame helper is dropped when the graph is
  adapted (`graph::use_mesh_normal_frame`).
- A graph's roughness goes through `specular_aa_roughness` (normal-map spread, geometric normal turn).
- Nodes the materials add (`graph_nodes.rs`): `detail_normal` (overlay a tiled detail normal map, slopes add),
  `micro_roughness`, `instance_color`, `instance_roughness`, `grazing_gloss`. Defaults are modest and apply to
  an unwired amount. The per-instance nodes vary only where the drawer sets `material_instance_key` (virtual
  geometry's shade today).
- The importer adds `grazing_gloss` and `instance_color` to a blended base colour it imports as a foliage stencil.
