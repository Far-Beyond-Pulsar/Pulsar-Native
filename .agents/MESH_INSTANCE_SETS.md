# Mesh instance sets

One component (`InstancedMeshComponent`, plugin `pulsar.meshes`) draws a mesh many times from a binary file of
transforms: no scene object, no component and no CPU row per instance. Made for levels of hundreds of thousands to
millions of placed pieces drawn with virtual geometry. State: see "As built" at the end.

## The file (`.meshinstances`, version 2, little endian)

One file holds any number of **sets** (a set: the placements of one mesh with one choice of materials). A component
names the file and a set in it. Version 1 (JSON, written by the importer before this) is refused with a message that says to
import the source again; nothing ever placed it.

| Offset | Type | Header field (64 bytes) |
|---|---|---|
| 0 | 8 bytes | magic `PULMINS\0` |
| 8 | u32 | version, 2 |
| 12 | u32 | set count |
| 16 | u32 | cell count (all sets) |
| 20 | u32 | record count (all sets) |
| 24 | u64 | byte offset of the set table (a multiple of 8) |
| 32 | u64 | byte offset of the cells (a multiple of 32) |
| 40 | u64 | byte offset of the records (a multiple of 32) |
| 48 | u64 | byte offset of the names |
| 56 | u32 | bytes of the names |
| 60 | u32 | 0 |

**Set**, 32 bytes: `name_offset u32` (from the start of the names), `name_length u32` (UTF-8 bytes; the mesh's path
relative to the file's own folder, or empty), `first_cell u32`, `cell_count u32`, `first_record u32`,
`record_count u32`, `custom_at u32`, `custom_floats u32`. The last two are room for real per-instance data: an optional side column of
`custom_floats` f32 a record, in the records' order, starting `4 * custom_at` bytes into the file. No reader uses it yet: write 0 and 0
(a reader ignores a column it does not know). Sets follow each other: set *i+1* starts where set *i* ends, in cells and in records.

**Cell**, 32 bytes: `min f32 x3`, `first u32`, `max f32 x3`, `count u32`. The box of the *positions* of its records (not of
the mesh), its first record counted **from the set's first record**, and how many it has: **1 to 64**. The cells of a set
follow each other and cover all its records. Records in a cell must be near each other (sort by Morton order of the
position, then cut every 64): it is the unit the renderer culls by.

**Record**, 32 bytes:

| Offset | Type | Field |
|---|---|---|
| 0 | f32 x3 | position, in the component's object space, metres |
| 12 | i16 x9 | the three columns of the 3x3 matrix (x axis xyz, y axis xyz, z axis xyz), each `round(value / 2^e * 32767)` |
| 30 | i8 | `e`: the smallest integer with every abs(value) <= 2^e (-126 to 127) |
| 31 | u8 | the instance's random value, 0 to 255: what a material's per-instance variation is keyed by. Write one that belongs to the piece (a hash of its position), not to its place in the file |

`p_world = object * (M * p_mesh + position)`. Any affine matrix fits: rotation, stretch, shear, mirror (negative
determinant). The error of a value is at most 1.6e-5 of the largest value's power of two: under 0.7 mm at 20 m from the pivot of an
unscaled piece.

Python writer (numpy); `sets` is a list of
`(name, positions (n,3) float, matrices (n,3,3) float with the axes in COLUMNS, randoms (n,) uint8 or None)`:

```python
import numpy as np

def morton(p):
    lo, hi = p.min(0), p.max(0)
    q = ((p - lo) / max((hi - lo).max(), 1e-9) * 0x1fffff).astype(np.uint64)
    def spread(v):
        for shift, mask in ((32, 0x1f00000000ffff), (16, 0x1f0000ff0000ff), (8, 0x100f00f00f00f00f),
                            (4, 0x10c30c30c30c30c3), (2, 0x1249249249249249)):
            v = (v | (v << np.uint64(shift))) & np.uint64(mask)
        return v
    return spread(q[:, 0]) | (spread(q[:, 1]) << np.uint64(1)) | (spread(q[:, 2]) << np.uint64(2))

RECORD = np.dtype([("position", "<f4", 3), ("axes", "<i2", 9), ("exponent", "i1"), ("random", "u1")])
CELL = np.dtype([("min", "<f4", 3), ("first", "<u4"), ("max", "<f4", 3), ("count", "<u4")])

def random_of(positions):
    w = np.asarray(positions, "<f4").view("<u4").astype(np.uint64).reshape(-1, 3)
    h = (w[:, 0] * np.uint64(0x9e3779b1)) & np.uint64(0xffffffff)
    for k in (1, 2):
        h = ((h ^ (h >> np.uint64(15)) ^ w[:, k]) * np.uint64(0x85ebca6b)) & np.uint64(0xffffffff)
    return ((h ^ (h >> np.uint64(16))) & np.uint64(0xff)).astype(np.uint8)

def write_meshinstances(path, sets):
    table, cells, records, names = [], [], [], b""
    cell_total = record_total = 0
    for name, positions, matrices, randoms in sets:
        order = np.argsort(morton(np.asarray(positions, "f8")), kind="stable")
        p = np.asarray(positions, "<f4")[order]
        axes = np.asarray(matrices, "f8")[order].transpose(0, 2, 1).reshape(-1, 9)  # x axis, y axis, z axis
        assert len(p) and np.isfinite(p).all() and np.isfinite(axes).all()
        largest = np.maximum(np.abs(axes).max(1), 2.0 ** -126)
        mantissa, exponent = np.frexp(largest)             # largest = mantissa * 2^exponent, mantissa in [0.5, 1)
        exponent = np.clip(exponent - (mantissa == 0.5), -126, 127)
        r = np.zeros(len(p), RECORD)
        r["position"], r["exponent"] = p, exponent
        r["random"] = random_of(p) if randoms is None else np.asarray(randoms, np.uint8)[order]
        r["axes"] = np.rint(axes / np.exp2(exponent.astype("f8"))[:, None] * 32767)
        starts = np.arange(0, len(p), 64)
        c = np.zeros(len(starts), CELL)
        c["min"], c["max"] = np.minimum.reduceat(p, starts), np.maximum.reduceat(p, starts)
        c["first"], c["count"] = starts, np.minimum(64, len(p) - starts)
        text = name.encode()
        table.append((len(names), len(text), cell_total, len(c), record_total, len(r), 0, 0))
        names += text; cells.append(c); records.append(r)
        cell_total += len(c); record_total += len(r)
    sets_at, cells_at = 64, 64 + 32 * len(table)
    records_at = cells_at + 32 * cell_total
    names_at = records_at + 32 * record_total
    with open(path, "wb") as f:
        f.write(b"PULMINS\0" + np.array([2, len(table), cell_total, record_total], "<u4").tobytes()
                + np.array([sets_at, cells_at, records_at, names_at], "<u8").tobytes()
                + np.array([len(names), 0], "<u4").tobytes())
        f.write(np.array(table, "<u4").tobytes())
        for part in cells + records: f.write(part.tobytes())
        f.write(names)
```

## The component

| Property | Meaning |
|---|---|
| `mesh_asset` | the `.mesh`, project-relative |
| `material_slots` | as a `StaticMeshComponent`'s (JSON); empty: the mesh's own. Two-sidedness is the material's |
| `instances` | the `.meshinstances` file, project-relative |
| `set` | which set of the file, 0 the first |
| `virtual_geometry` | draw its clusters (default); off, or a mesh that cannot be virtual geometry: the classic path |
| `cast_shadows` | default on |
| `receives_decals` | default on; off, no decal paints the set's placements (`MESH_SET_NO_DECALS`). A set whose placements differ in it is two sets |
| `reverse_culling` | show the faces that point away from the camera instead of the ones that point at it (off by default). A mirrored placement of such a set shows its own faces again. Normals stay the mesh's |
| `fade_start`, `draw_distance` | metres from the camera to an instance's bound: it dissolves from the first to the second and is not drawn past the second. Equal (or a start past the end): a hard cut. `draw_distance` 0: never. Its shadow ends at `draw_distance`, without a dissolve |

## Design

**Owner and layer.** All of it is the meshes plugin's: file, record and GPU rows with their WGSL in `helio-mesh-api`
(`instance_sets`), component, loader and residency in `meshes_component`, passes in `helio-pass-instance-sets`. Helio's core
learns nothing. The mesh itself is held by the existing holder for owners without objects
(`OwnedGeometryWant`): one hidden holder a distinct mesh, which cooks and streams its clusters and keeps its fallback.

**A second source for the same cluster path.** Virtual geometry already draws "runs" over instances another
pass lists (`VgRun::FOLIAGE`). Sets are one more run (`VgRun::SETS`): the cull, raster and shade passes are used as they are.

GPU stages a frame:

1. *Cells, early.* One lane a cell of 64: box against the view, draw distance, size on screen, last frame's depth. A cell only the
   depth rejects is set aside whole.
2. *Instances, early.* One workgroup a cell that passed, one lane an instance: the mesh's own box under the instance's matrix (exact for
   stretched ones) against the same tests; one hidden by depth is set aside as a bit. Survivors get a `GpuVgInstance` and an
   object row a section, or a classic draw. The row carries the random value and the dissolve's level, which the raster tests with the
   engine's dissolve (`mesh_dissolve_keeps_geometry`).
3. The run's early cull, raster and depth pyramid (existing).
4. *Late.* What was set aside, against this frame's depth; survivors are appended and queued for the run's late cull. So nothing is
   drawn a frame late, and nothing hidden costs a row.
5. The run's late cull, raster, shade (existing).

*Shadows:* the sets have a drawer of their own in the `ShadowCasters` phase (the shadow drawer of the meshes is not changed). For
each static face the lights redraw, of every kind of light, it lists cells, then instances, as 8 bytes each into one indexed draw a
section, from the mesh's fallback. A face draws at most 24 million triangles
(the project setting `mesh_instances.shadow_triangles`), less by its area for one under 1024 texels a side and
no less than a quarter. Past it the pass finds a width in texels of the
face under which only some casters are drawn: a piece half as wide with a chance of a quarter, which is its share of the area, and as wide as that
width when it is. So the shade on the ground stays what it was, of fewer and coarser casters; leaving the smallest out altogether kept 57% of
it on the test's field of 178,469 pieces. A number from the record's position in its set decides, so splitting a set or loading its parts in another order keeps the same casters; one pass adds the triangles up by width and a second finds the cut, so it is right the first time the face is
drawn. **Which ones, as the camera moves:** a face is drawn again
only when its cascade moves on by a step of its lattice (or grows by an eighth of an octave), a light or a set changes; between those nothing changes. The
cut then stays as long as what it leaves is three quarters to all of the budget; past that it goes to where seven eighths are drawn, and the
casters left change by a few and in width by an eighth of an octave. So the same view can be cut in more than one way, by what the face drew before
(while the level loaded, say); a change of a set or of the budget finds every cut anew. The choice depends on the widths in texels of that face, never on the distance from the eye, so
the next cascade out leaves out more. A finding and the statistics `meshes.set_casters_left_out` and `meshes.set_caster_texels` say how many;
`meshes.set_instances_drawn`, `meshes.set_clusters_drawn` and `meshes.set_triangles_drawn` say what the view drew. *Classic path:* the same
list as `ClassicInstanceSource` for the G-buffer drawer. *Motion:* a set has a current and a previous object matrix; its records do not
move. *Rays:* at most 4,096 instances (`mesh_instances.ray_instances`) of all sets are in the acceleration structure (`crate::instanced_mesh_rays`): those that look largest from the
eye among what the ray-tracing culling settings keep. A worker finds the cells and reads only their records, twice as many as are kept, because a
cell across a jump of the sort order is wide; each is an instance of the
holder's acceleration structure (the fallback), with no light of its own to sample.

**Many small sets.** Sets of one mesh and materials form a group: they share the mesh's holder, its sections and its draws (one a section and
winding in the classic list, one a section in a shadow face), whatever their objects, distances and flags are. No set has a bind group, a pipeline or a
dispatch of its own. A set costs one row of 160 bytes and at least one cell. On the CPU a frame with no change compares counters; objects that move
are looked up in the set of objects the sets stand on.

**Bounds.** Every loop is bounded by a cell's 64, a mesh's sections, or a declared capacity. Rows grow from the counts read back, to a
ceiling the device allows; what does not fit is counted and raised as a finding. Classic and shadow draws have a triangle budget too.

**Memory**, 2,292,380 records in 806 sets: records 70.0 MiB, cells 1.7 MiB, set-aside lists 0.6 MiB, set rows 0.2 MiB. Rows of what is
visible: about 0.35 KiB an instance and section (45 MiB at 131,072). One object each needs 512 MiB of object rows alone. On the CPU: the cells
(44 bytes each, 1.6 MiB, for picking); records are read from the file by a worker, uploaded and dropped.

**Scaling.** GPU: cells (flat, 64 a workgroup), then visible instances, then visible clusters. CPU: sets that changed. Upload: none when nothing
changes.

**Measured** (2026-12-23, one 4090 with nothing else on it, 2560x1440, medians of 120 frames, `many_small_sets_draw_what_one_large_set_draws`
prints them). One mesh of 76,800 triangles. The shadow maps were settled: drawing a dense face anew is not in it.

| Instances | Sets | Seen: instances, clusters, triangles | GPU, whole frame | CPU, whole frame |
|---|---|---|---|---|
| 0 | 0 | | 4.6 to 5.0 ms | 3.6 to 4.5 ms |
| 1 | 1 | 0 | 5.0 | 3.3 to 5.6 |
| 1,000 | 1 | 732, 6,161, 0.6 M | 5.4 to 5.6 | 5.6 to 5.7 |
| 100,000 | 1 | 52,621, 448,703, 45 M | 10.0 to 10.2 | 4.0 to 5.6 |
| 178,469 | 1 | 130,688, 1,073,786, 108 M | 12.1 to 12.2 | 4.7 to 8.1 |
| 178,469 | 1,121 | the same | 12.2 to 12.3 | 4.1 to 10.3 |

More sets of the same mesh cost nothing that shows; what is seen costs. At 178,469 the cluster raster takes 4.7 ms, culling cells and instances 0.44, culling
clusters 0.44. The shadow pass takes 0.09 while nothing changes: only the GPU knows in time whether a cascade of the sun moved, so its faces are gone over,
as one batch, in every frame the lights' atlas is asked for them. The CPU times are noisy: the machine was compiling.

## Settings

Project Settings, group `mesh_instances`; all act at once, without a restart. A limit that changes the picture is a finding that names its setting.

| Key | Default | Range | What it does |
|---|---|---|---|
| `shadow_triangles` | 24 (millions) | 1 to 200 | triangles in one shadow map; statistics `meshes.set_shadow_triangles` against `_limit` |
| `share_shadows` | on | | past that, some small instances cast for the others; off: the smallest cast none and the ground gets lighter |
| `max_instances` | 1,048,576 | 65,536 to 4,194,304 | instances a frame draws, once a material section; `meshes.set_instances_drawn` against `meshes.set_instances_limit` |
| `classic_triangles` | 64 (millions) | 1 to 512 | triangles a frame draws without virtual geometry; `meshes.set_classic_triangles` against `_limit` |
| `ray_instances` | 4,096 | 0 to 16,384 | instances traced light sees; `meshes.set_ray_instances` against `_limit` |

Clusters have no limit of their own: `virtual_geometry.max_visible_clusters` holds for the sets' run as for the others.

## Limits

- An instance is not an object: nothing collides with it, no script finds it, and the editor selects it and shows it but does not move it.
- Transparent and forward-only sections are not drawn; a finding names the mesh. So is a mesh of more than 256 sections.
- The classic path (`virtual_geometry` off, or not cooked yet) has no per-instance material variation, as for objects, and at most 64
  million triangles a frame; what is over is not drawn and a finding says so.
- Sets are drawn in the main view only, not in portals, planar reflections or captures of a view of their own.
- Shadows come from the fallback mesh, and a set whose object moves draws the lights' static maps again.
- A file written again on disk is read when the level is loaded again.
- Rays: 4,096 instances by default, and an emissive section lights only what a ray hits it from.

## Overlap with the virtual geometry pull requests (Plugin_Meshes 89, Pulsar-Native 2454)

Files both change; here each is a hook of a few lines:

| File (`plugins/vendor/meshes/`) | This change |
|---|---|
| `vg/format/src/run.rs` | the run `SETS`. Its `dense` field goes when 89 removes it |
| `feature/vg/src/lib.rs` | the run in the lists of runs, its nodes |
| `feature/vg-cull/src/pass.rs` | the run's instance buffers and gate |
| `vg/format/src/lib.rs`, `vg/format/shaders/vg_format.wgsl` | the instance flag `INST_REVERSED_FACES` (bit 11) |
| `feature/vg-raster/src/pass.rs` | the row dissolve's shader constant |
| `feature/vg-shade/shaders/{vg_common,vg_shade}.wgsl` | the variation key and the reversed faces read from a set's row |
| `component/src/host_part.rs` | the host beside the others; 89 changes only `virtual_geometry_runtime_settings` |
| `ledger.toml`, `AGENTS.md`, `README.md` | rows and crate lists |

In Pulsar-Native: `Cargo.toml` (a member, a dependency), `Cargo.lock`, the submodule pin.

## As built

| Part | Where |
|---|---|
| The record and its decode, for any kind that places geometry freely | `helio-mesh-api`: `instance_record.rs`, `shaders/instance_record.wgsl` (`//!use mesh_instance_record`) |
| File, rows and their WGSL | `helio-mesh-api`: `instance_sets.rs`, `instance_set_rows.rs`, `shaders/instance_sets.wgsl` |
| Component | `meshes_component::components::instanced_mesh_component` |
| Reading, residency, rows, findings | `meshes_component::instanced_mesh_host` |
| Picking (an instance by its number) | `meshes_component::instanced_mesh_pick` |
| Rays | `meshes_component::instanced_mesh_rays` |
| Passes | `helio-pass-instance-sets` |
| The importer writes the file | `meshes_component::import::instances` |
| Tests | `helio-pass-instance-sets/tests/{shaders,gpu}.rs`, `plugins/installed/tests/mesh_instance_sets.rs` (pictures against single objects, and the costs it prints), `helio-mesh-api/tests/script.meshinstances` (a file the script above wrote, read by the Rust reader) |
