# Streaming mesh instance sets (design, not built)

What of a set (`MESH_INSTANCE_SETS.md`) can leave memory by distance, under the rules of `LEVEL_STREAMING_PLAN.md`. Numbers are
**calculated** for the large sample level used to test instancing, the whole level (2,292,380 pieces, 1,510 placement groups, 568 meshes), from its placements, bounds and
cooked files at its ten reference cameras; nothing was run. 50 meshes without a cook are scaled in. MiB throughout.

## 1. What it would save on this level

| Held on the card | MiB | Leaves by distance |
|---|---|---|
| Instance records, all pieces | 70 | 46 with the 256 m range (24 stay), but see section 2; 2 at one pixel |
| Cells | 1.1 | never: they are what decides |
| Fallback copies (shadows, rays) | 1,320 to 1,910 | **under 1 %** |
| Ray structures of the meshes | 1,260 to 1,490 | **under 1 %** by distance; about 270 to 310 if only traced meshes have one (4,096 instances: 203 to 249 of the 568 meshes) |
| Virtual geometry pages | 640 | fixed pool, by demand already; 228 of it are root pages of all meshes |
| Virtual geometry hierarchies | 27 (51 with Plugin_Meshes#89) | under 1 % |
| Mesh textures | up to 3,072 | by demand and budget already |
| Lighting, targets and the rest, as measured in the slice | about 4,400 | do not depend on the set |

The two ranges are two ways to count: from the cooked clusters, and scaled from what the slice of 225 meshes was measured to hold.

**Why the larger part does not leave:** the level uses the same meshes everywhere. Within 256 m of every camera there are 564 to 567 of the
568 meshes and 99 % of the mesh data; within 64 m still 87 to 98 %. A coarser copy for meshes that look small does not help either: at an error of
4 pixels it saves 3 to 7 %, because half of all fallback triangles are in 20 meshes and those stand near. So the rows are small and the
meshes do not leave. Distance is the wrong lever for this level; it is the right one for a level of several places with different meshes.

**What does help here**, all of it outside this plan: the old copies of the growing pools (5,218 MiB of pools in the slice for about 1,200 of
geometry; fix built in the memory series, not measured). **The two largest blocks left are not geometry:** about 4,400 for lighting, targets
and the rest, to be broken down by owner on the slice, and up to 3,072 of textures, which is the budget's limit and not a measured need.

## 2. Distance alone would damage the picture

Beyond the range of `LEVEL_STREAMING_PLAN.md` (256 m, doubled for each doubling of the size past 64 m) stand 0.92 to 0.95 million pieces 4 pixels or
larger and 0.3 million of 16 or larger, before anything hides them. Sets have no far stand-in. So a cell may leave only when **both** hold:

1. every viewer is past `1.15 * load_range * 2^k` of its box (that plan's rule, `k` from the largest piece in it), and
2. its largest piece is under `stream_min_pixels` there, or past its set's `draw_distance`.

At one pixel 96 to 99 % of the records stay, at four 72 %. Until a stand-in for far cells exists, streaming rows saves 2 to 20 MiB here.

## 3. What needs the rows, and what does not

| User | Needs the row on the card |
|---|---|
| Main view, far shadows (a caster behind the viewer too: the rule has no direction) | yes, rule 2 |
| Rays: reflections, traced shadows, GI | no: a worker picks up to `ray_instances` and reads their records from the file |
| Picking | no: cells in memory, records from the file |
| Impostors, collision | sets have neither |

## 4. Design

**One system.** Sets add no distances and no switch: `level_streaming`, `streaming_cell_size` and `streaming_load_range` of the level decide, and the
sources are the ones `LevelStreaming::step` reads. Off: everything stays, as today. The component's own object never streams (its class
declares no reach). The editor keeps everything, as that plan says.

**A. Meshes (step 1).** Three facts, each with the owner it has today:

- *Wanted.* `InstancedMeshHost` withdraws a group's `OwnedGeometryWant` while no cell of its sets is wanted, and gives it back when one comes within
  range. The holder's 60 s grace then releases the copy, pages, ray structure and texture references in the ways that exist. No budget is added.
- *Traced.* A holder of sets has a ray structure only while an instance of its mesh is among the traced ones. It is built before the instance joins
  the scene and leaves after the same grace. Until it is built the traced selection stays as it was, so an entering mesh must not leave a frame
  without its reflection or shadow; a test compares every frame of a walk with a scene that holds all structures. This is the per-mesh weight that the planned budget for ray structures (`VRAM.md`, a note, not built)
  orders by: largest angular size. One budget for sets and objects.
- *Loaded first.* Wants carry the nearest cell's distance, so meshes load nearest first. How much loads at once is the memory series' to limit.

**B. Rows (step 2).** The unit is a *run*: 64 consecutive cells, up to 4,096 records, 128 KiB in the file and on the card. The file format stays.

- The cell rows stay on the card. A cell that is out has `count` 0, which the cull already skips: no shader changes.
- A tick with no source moved a sixteenth of a cell does nothing. Otherwise a worker goes over the runs (about 1,500 here) and lists what comes and goes.
- A worker reads; at most 1 MiB is uploaded a frame, nearest first; loading goes before leaving. A place is used again only after its
  cells are written empty.
- **Risk:** arriving rows change the lights' static shadow maps, and drawing a dense one again is the most expensive frame we have. Runs therefore
  arrive in groups, and only faces their box touches are redrawn. This needs a box-limited redraw that the lights' atlas may not have (not checked).

## 5. Settings, statistics, findings

| Setting | Default, limits | Meaning |
|---|---|---|
| World Settings, "Level Streaming" (exist) | off; 64 m; 256 m | also decide for mesh instances |
| `mesh_instances.stream_min_pixels` "Smallest Size Kept" (new, step 2) | 1; 0 to 32 | an instance larger than this on screen is never unloaded. Higher saves memory; distant pieces disappear |
| `mesh_instances.ray_instances` (exists) | 4,096; 0 to 16,384 | also how many meshes hold a ray structure |

Statistics: `meshes.set_meshes_held` of `set_meshes_total`, `set_ray_structures_held`, and in step 2 `set_records_held` of `set_records_total`, `set_runs_waiting`.
Findings: "Mesh instances arrive later than the camera" (names Load Range; raised when a wanted run waits over a second) and an unreadable file
(exists). All live but the level's own switch, which acts when a level loads, as today.

## 6. Steps, gates, recommendation

| Step | Saves here | Gate |
|---|---|---|
| 1. Meshes: wanted and traced | about 0.3 GiB, all from ray structures | the level's ten cameras: same picture, measured MiB; a test level of two places 1 km apart with different meshes holds one place's meshes; a camera going back and forth across the edge loads once |
| 2. Rows | 2 to 20 MiB | picture unchanged at one pixel; no frame over budget; a walk across the level; the shadow redraw measured |

**Decided (2026-12-23):**

1. First the whole level is measured with the memory series in, so that the table above has real numbers.
2. Step 1 is built on the shared local base, after the sets are adapted to Plugin_Meshes#89. The ray structures of traced meshes only come
   first. One owner writes it, agreed with the work on streaming the fallback copies, which touches the same structures. If anything
   visible changes it gets a setting.
3. Step 2 is not built now. At 32 bytes a piece it pays from about 15 million pieces (roughly 0.5 GiB), or when far cells have a stand-in.

**Not verified:** what occlusion hides beyond the range; how long a ray structure takes to come back and what its absence looks like meanwhile; the
number of traced meshes, which assumes a selection by size alone. Step 1 changes `ray_scene.rs` (also in Plugin_Meshes#135) and stays on the local base.
