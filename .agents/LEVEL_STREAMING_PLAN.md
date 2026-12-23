# Level streaming: ordinary objects by distance

A level holds every one of its objects in the world from load to end. This plan
keeps only the ones near the viewer: the rest wait as cells and are hydrated and
taken out again while the game runs. Terrain (`pulsar.voxel`), foliage and
textures stream by their own systems and are not touched.

Status: phase 1 built, phases 2 to 4 not started. "As built" is at the end.

## 1. What exists

| Piece | Owner | Used here |
|---|---|---|
| Prepare on a worker, hydrate in 4 ms steps | `engine_backend::scene::runtime_level` | a cell is a small level file hydrated by the same `LevelHydration` |
| Level switch and end | `pulsar_game::tick::levels` | holds the streaming state; ends it with the level |
| Where the viewer is | `World::asset_focus`, set by the renderer (`scene::set_asset_view`) | the first streaming source |
| Who the player looks through | `ViewTargets` | the second source |
| Taking a tree out | `SceneWorldExt::despawn_tree` on the children index | unloading |
| Per-class plugin declaration | `ClassSpec` | a new optional field |
| Sublevels | `sublevel_display` | unchanged; a display stays in the world |

Nothing decides by distance which ordinary objects exist. That is the gap.

## 2. How others do it

From general knowledge, not checked against current documentation.

- **Unreal World Partition**: one level, actors sorted into grid cells at cook,
  larger actors into coarser grid levels; streaming sources (players) activate
  cells within a loading range. Actors opt out with "Is Spatially Loaded", and an
  actor referenced by an always-loaded one is loaded with it. HLOD stands in for
  unloaded cells. State of an unloaded actor is lost unless the game saves it.
- **Unity**: scenes loaded additively by script, or DOTS subscenes with
  serialized entity sections. No automatic distance rule for GameObjects.

Taken: cells made automatically from one level, coarser cells for larger objects,
references keep an object loaded. Different: a class streams only when its plugin
says so, so an object with unknown behaviour is never removed under a game; and
what play changed is not lost (section 5).

## 3. What streams

Opt in per level, in `world_settings`; off is today's behaviour:

| Key | Default | Meaning |
|---|---|---|
| `level_streaming` | `false` | on for this level |
| `streaming_cell_size` | 64 m | side of the smallest cell |
| `streaming_load_range` | 256 m | how near a source brings a smallest cell in |

A class declares itself in its plugin:

```rust
.class::<StaticMeshComponent>(ClassSpec { streams: Some(reach), ..Default::default() })
```

`reach(&dyn Any) -> Option<f32>` is how far the component matters around its
object, in the object's own units: a mesh's bounding radius (stated in a v5 `.mesh`
header, read once from the vertices of an older file), a point light's range. `None`
keeps the object in the world: a directional light, a mesh that is not a native `.mesh`.

The unit is a whole subtree. It streams when all of this holds:

1. every component in it is enabled or not, of a class that streams, with a known reach;
2. no object outside it names one of its ids anywhere in its data, so no
   reference can dangle;
3. nothing in it defines a space, belongs to a content space or is a camera.

A placed class (script), a dynamic body, a singleton, a sublevel display and any
class nobody declared therefore stay in the world.

An object with no components (a folder, an empty) whose subtree does not stream
as a whole, or is wider than half a smallest cell, stays in the world and its
children are looked at one by one. A level kept under one folder still streams.

## 4. Cells

A unit is a sphere: its objects' reaches under their world transforms. It goes to
the grid level `k` whose cell size `cell_size * 2^k` is at least its diameter, in
the cell that holds its centre. The cell's box is the union of its spheres.

A cell is wanted when a source is within `load_range * 2^k` of its box, and let go
when every source is beyond 1.15 times that. Bigger objects come in from
proportionally further, so what pops in has about the same size on screen
whatever its size is.

Per tick, after the frame's scripts:

1. Read the sources, under the world's read lock. If none moved more than a sixteenth of a
   cell since everything was in its place (`LevelStreaming::is_settled`), the tick is done:
   the write lock, which the renderer would wait for, is not taken.
2. Pick the nearest wanted cell not in the world, or the furthest unwanted one.
3. Hydrate or take out, within `STREAMING_BUDGET` (2 ms); a cell can span ticks.

Loading goes before unloading. When a level starts, the cells around the editor
camera and the sources are hydrated before the level counts as loaded.

The search is linear in the number of cells. 1 km2 at 64 m is 256 cells; a level
of 16 km is 65,536, about 0.1 ms per search. A tree over cells is later work.

## 5. What play changed

- **Ids are stable.** An object comes back with the same `StableId`.
- **Destroyed by play**: when a cell is taken out, each of its objects no longer in
  the world is remembered and left out when the cell returns.
- **Changed by play**: a unit whose objects were moved, reparented, renamed, hidden,
  or given or lost a component or child since it arrived stays in the world until
  the level ends. The cell's other units still leave.
- A value a script wrote to a streaming component itself (a light's colour) is not
  seen in phase 1 and comes back as authored. Phase 3 closes this.
- **Unloading is not destroying.** Saved games (`pulsar_game::save`) tell what the
  streaming did from what play did by reading the change journals before and after each
  streaming step (`.agents/SAVE_GAMES.md`, "Levels that stream"). A level loaded from a save
  keeps what the save speaks of out of its cells (`split_for_streaming(kept)`).

## 6. What does not stream yet

- **Editor**: always the whole level. Play-in-Editor adopts the editor's world, so its
  first level is whole too; a level it switches to streams.
- **Multiplayer**: a session with a network role keeps the whole level. The server has
  to stream around every player, and a client must not remove what the server
  replicates.
- **Physics**: colliders are not declared, so a mesh with a collider stays until
  `pulsar.physics` declares its static ones. Before that the ground must be
  guaranteed under a player: a source moving faster than cells arrive.
- **Beyond the range there is nothing.** Impostors (`MESH_IMPOSTOR_PLAN.md`) only draw what
  is in the world. Set the range by what may disappear.
- **Memory**: the unloaded cells stay in memory as parsed records. The savings are the
  world's rows, GPU rows and assets, not the file.

## 7. Phases

| Phase | What | Gate |
|---|---|---|
| 1 | Plan on the worker, cells in the game loop, `ClassSpec::streams`, meshes and lights declare, settings fields | a level of 100,000 objects holds only the near ones; a walk across it returns every object with its id; no step over budget |
| 2 | Static colliders declare; the ground gate; level on disk per cell | falling through is impossible in a test that outruns the cells |
| 3 | A changed unit leaves and returns with its changes (the save games' per-object difference) | a changed object survives a round trip |
| 4 | Multiplayer sources; Play-in-Editor from the snapshot; far stand-ins for cells | two players far apart both have their surroundings |

## 8. Risks

- Popping at the range edge: the range is the author's, and the size rule helps.
- Script code that looks up a streamed object by name or id finds nothing while it is
  out. The reference rule covers ids in level data, not ids built in code.
- A unit is hydrated object by object, so gameplay can see an object of an arriving
  cell before its components.

## 9. As built (phase 1)

| What | Where |
|---|---|
| The plan: which trees stream, cells, references | `engine_backend::scene::level_streaming::plan`, `PreparedLevelFile::split_for_streaming`, on the prepare worker |
| The run: cells in and out, what play changed | `engine_backend::scene::level_streaming::run`, `LevelStreaming::step` |
| In the game | `pulsar_game::tick::levels`: `Stage::Surroundings` (the start), `stream_level` (each tick, after the scripts), `TickLoop::level_streaming` |
| Declaring a class | `ClassSpec::streams`, a `StreamingClassRegistration` of the plugin's origin, gone with a disabled plugin |
| Declared | static mesh, LOD group and virtual geometry (`meshes_component::streaming`), light (`LightComponent::streaming_reach`; a directional light stays) |
| Settings | World Settings, "Level Streaming" (`ui_level_editor` `world_settings/streaming_fields.rs`) |

- **Why an object stays** is in the log when a level is split: how many objects each class
  that does not stream kept in the world. That is where to look when a level streams less
  than expected.
- **A level saved before 2.2** (world-space transforms) loads whole and logs a warning that
  names the remedy: saving it in the editor writes the current version.
- **The viewer is reported while nothing loads too.** `scene::set_asset_focus` and
  `set_asset_view` used to write only while asset work was pending, so a settled scene kept
  a stale position. They now also write once the viewer moved 1 m.
- **Where a level starts**: the editor camera saved in it, or the origin. It is the viewer
  until the level's first frame is drawn.

Measured on a cloud machine (release, CPU only, no assets or renderer): 99,856 objects over
3.2 x 3.2 km with a small test component each, default settings, one source.

| | Whole level | Streaming |
|---|---|---|
| Objects in the world | 99,856 | 1,303 at the start, 3,140 at most |
| Putting the level into the world | 910 ms | 10 ms, after 210 ms of sorting on the worker |
| A tick while moving at 100 m/s | none | median 0.2 us, p99 1.1 ms, worst 1.6 ms |

Reading and checking the file is the same for both (2.2 s here, on the worker).

### What arriving objects cost the frame

The first check on a real PC (20,000 meshes and 500 lights, crossed at 100 m/s, about 136
objects a second in and out) loaded faster and used less memory than the whole level, but the
median frame went from 19.8 to 29.5 ms while cells came and went. Four causes, none of them in
the choice of cells:

| Cause | Fix |
|---|---|
| A new object that names a loaded asset made SceneDB bind the asset to **every** object that names it, so one tree in marked every tree's rows changed | the asset is bound to the new holders only (`scenedb_impl::assets`, `take_touched_assets`) |
| Each changed column was its own buffer writes, encoder and submit | all scattered columns of a flush share one upload, one compute pass and one submit (`ScatterBatch`) |
| Decoding a mesh component looked its file up on disk each time, while the world was locked | `mesh_source` remembers the files it found (`meshes_component`) |
| The write lock was taken every tick | step 1 above |

Measured on a cloud machine (release, software adapter, SceneDB and the mesh class only, no
renderer): 20,164 mesh objects sharing a few files, 600 frames at 3.33 m a frame.

| ms per frame | Before, mean / p95 / worst | After, mean / p95 / worst |
|---|---|---|
| Streaming step | 0.24 / 1.25 / 2.0 | 0.22 / 1.07 / 2.8 |
| Asset pump | 0.84 / 5.65 / 7.8 | 0.05 / 0.28 / 0.6 |
| Changes to the GPU | 0.84 / 4.75 / 9.7 | 0.07 / 0.28 / 2.1 |

The disk lookups cost little on that machine; on the PC one object took 0.42 ms to put in,
most of the step. A step still ends only between objects, so one slow object overruns the
budget by itself.

**Any change to the scene re-runs what is derived from it** (scene derivations, joins): a cost
of the frame's design that one moving object pays as well, not of streaming.

**On a real GPU, after the fixes** (RTX Spark laptop, 2800x1575, Vulkan, nothing else running): the
same generated level, 20,667 objects, crossed twice at 100 m/s, each setting run twice in turn.

| While moving | Off | On |
|---|---|---|
| Median frame | 28.0 to 30.0 ms | 25.4 to 26.0 ms |
| 99th percentile | 40.4 to 44.6 ms | 31.7 to 32.7 ms |
| Frames over 33.3 ms | 23 to 29 % | 0.1 to 0.5 % |
| GPU time, median | 23.5 to 25.1 ms | 20.0 to 20.6 ms |
| Level in the world after | 2.0 s | 1.4 s |
| Objects in the world | 20,667 | 460 to 750 |

The nearest cell that was not in stayed 253 m away or more (the range is 256 m). The gain is
drawing less: that machine is limited by its GPU. A frame in which cells change costs its CPU
about 2 ms more than one in which none do, so a level that is limited by the CPU gains less or
nothing; that case is not measured.

**What it looks like**: beyond the range there is nothing. At ground level the farthest buildings
on the horizon are missing, and from 700 m up only what never streams is left. Far stand-ins for
the cells that are out are not built; until they are, a level with long views needs a longer range
(`streaming_load_range`) or streaming off.
