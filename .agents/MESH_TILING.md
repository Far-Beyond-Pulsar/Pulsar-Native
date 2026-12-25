# Culling large static meshes in tiles

A mesh that spans the world (a terrain) used to be drawn whole every frame. Every cull stage (frustum, Hi-Z, baked
visibility, the shadow casters') works on object rows, one a section, and each row carried the instance's one bounding
sphere: with the camera inside that sphere, nothing was ever culled. Now a large mesh is split into spatial tiles as it
loads, and each tile is a row with its own sphere, so the same stages cull it piece by piece.

## How it works

Load-time tiling: the `.mesh` file and the import are unchanged.

- `meshes_component::mesh_tiling`: a k-d split of each section's triangles on the asset worker; indices by tile,
  vertices by first use; one bounding sphere a tile. Triangles and vertex data are only reordered, so the mesh draws the
  same surface from the same memory. Virtual-geometry and impostor meshes are left alone: they have their own culling.
- A tiled geometry has its own key (content id and tile options), so pools, BVH and BLAS never mix the two orders.
- `MeshSectionDraw` is 32 bytes: the section's sphere (zero radius: the instance's). Both scene joins read it.
- `INSTANCE_FLAG_NO_OCCLUSION`: tiles skip the Hi-Z test unless `mesh_tiles.occlusion_test` is on. That test reads the
  previous frame's depth, so a tile could appear a frame late after a fast turn.

Settings group `mesh_tiles`, read as a mesh loads (a change applies when the mesh loads again):

| Setting | Default |
|---|---|
| `enabled` | on |
| `min_triangles` | 500,000 |
| `min_extent` | 500 m |
| `tile_triangles` | 32,768 |
| `occlusion_test` | off |

An `LODComponent`'s authored levels do not apply to a tiled mesh (section counts differ): it keeps its own geometry.

## Why tiles

Measured before (2026-12-11, `forest_ref_layout` in the editor, 4090): the terrain's two meshes drew 10.9 M triangles a
frame from 2 draws, always in view, `meshes.batches_frustum_culled` 0; GBuffer 6.4 ms of a 31 ms frame. Expected with
tiles (arithmetic on the field of view, not measured): a third to a half of the triangles, 1.5 to 4.5 ms of GBuffer.
`STAT_VERTICES` counts indices: divide it by three for triangles.

- **Not virtual geometry.** Its cut simplifies, which moves the attributes a terrain's material reads per vertex, and
  its file and pages would be about twice the classic buffers (about 58 bytes a triangle, from one tree). A graded
  terrain grid has little below a pixel to remove, so what it would bring is the culling, which tiles give.
- **Not a cull on the CPU.** The section row already is a sub-range draw with its own bounds and its own cull; a second
  path would cost CPU each frame and miss shadows and Hi-Z.
- Prior art: chunked LOD (Ulrich 2002) without its per-chunk detail levels, which would change the look and need seams;
  the piece-by-piece GPU cull is that of Haar and Aaltonen (SIGGRAPH 2015).

## Open

- Not measured or compared: the picture with tiles on and off, GPU times, the shadow casters' draw count, load time added.
- A flat wide tile's sphere is much larger than the tile. A box a section would cull the ring of edge tiles; worth it only
  if a measurement shows that ring matters.
- A second Hi-Z pass (testing what was culled against this frame's depth) would remove the late tile and let
  `occlusion_test` be on.
