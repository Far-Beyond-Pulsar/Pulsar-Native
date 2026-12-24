# Voxel worlds

The voxel plugin (`pulsar.voxel`, `plugins/vendor/voxel`, its own repository)
documents itself:

- `plugins/vendor/voxel/feature/README.md`: the system (grid, terrain field,
  edits, chunk octree, invariants, measuring, tests) and, under "Load-in, CPU
  queries and failures", what a level's voxel load-in costs in the editor
  (measured), what CPU world queries cost, how failures are reported, and
  what is open.
- `plugins/vendor/voxel/feature/docs/chunk-octree.md`: the renderer's design.
- `plugins/vendor/voxel/world/docs/`: features, planet maps, the two-rate
  field, volumes.

What a host should know (2026-11-25, details and numbers in the README):

- A new voxel world draws its first chunk when its pipelines are compiled;
  generation after that is nearest first within a GPU budget (about 2 s to a
  settled view). In the editor the first chunk came 24.6 to 25.1 s after the
  project opened (46.2 to 46.8 s before the plugin compiled a bundle's
  pipelines side by side): 15.5 s of that is the renderer coming up, 9 s the
  voxel bundles compiling one after the other on one of the task queue's two
  long-task workers (`editor_task_queue`, `DEFAULT_DEDICATED_WORKERS`), the
  other being held by "Rebuild render pipeline".
- Measure it again without a profiler: run the editor with
  `PULSAR_VOXEL_STATS=1` and read `engine.log` for the `Compile voxel ...`
  tasks (queued, started, finished), `VOXEL_WORLD`, the first `VOXEL_STATS`
  line with `drawn_chunks` and the first with `settled=true`, and the
  `Slow UI work` tasks for UI-thread holds.
- The packaged game's load-in has not been measured.

Update (2026-11-25, editor open round 5, `.agents/GAMEPLAY.md` issue 22):

- The voxel node reads `helio_core::BuildHints` (the renderer's published payloads, and whether this is its
  first build) and calls `ChunkPass::precompile`, so the world exists and holds the scene's volumes while the
  graph builds: the draw, generation and ray bundles compile in the build's first half second, beside the
  graph's own pipelines, not when the first frame finds the volume. A rebuild's pass inherits the running
  world and starts nothing.
- Measured in the editor (Direct3D 12, this machine, the Earth project): first chunk 21.4 and 22.4 s before,
  10.8 to 11.5 s after; settled 23.4 and 24.9 s, then 13.3 to 13.5 s. What bounds it now is the generation
  bundle's longest kernel (`feature_block_candidates_main`, 6 s of DXC by itself; `tile_caves_main` 4.3,
  `tile_columns_main` 3.8, `tile_slope_heights_main` 3.2): splitting them is the next lever.
- A viewport whose only activity is ambient (terrain foliage wind, water) draws at `editor.viewport.ambient_fps`
  (default 15), not at the display's rate: `.agents/RENDER_RUNTIMES.md`, "Frame policy".

Texture streaming (2026-12-02, `.agents/TEXTURE_STREAMING_PLAN.md`, issues V-1 to V-5):

- The terrain reads the materials' texture table itself, so it notes the mip it
  reads of each texture like every kind: the node `helio.pass.voxel_feedback`
  (`Slot::Feedback`) runs a compute entry (`scene_demand`) over one pixel of each
  4x4 block of the frame's traced hits. What it costs follows the pixels the
  terrain covers, not the chunks or the world's extent; the details are in
  `plugins/vendor/voxel/feature/README.md`, "Texture feedback".
- It does not change the load-in: the entry is one more kernel of the draw
  bundle's module (small: it reads the hit and calls the materials' face
  function) and is compiled with the scene materials' publish pipeline, so it
  adds no bundle and no task. Measure the load-in again as above; the numbers
  taken with this change are in the plan's issue V-4.

Ground materials (2026-12-23):

- A terrain's look is its **material list** (`VoxelTerrainComponent::materials`, the "Materials" category):
  an entry restyles a built-in material (grass, stone, ...) or adds one of the terrain's own (numbers 27 to
  127), with a colour or a scene material (`.material`) for its top, sides and bottom. The sculpt tool, the
  layer stack, features and Blueprints name materials from the same list. The 128 numbers are what a voxel
  can hold; the built-in names are `helio_pass_voxel_planet::terrain::material`.
- The scene materials are the scene's shared instances (`helio_mats::instance`), so a terrain and a mesh
  showing the same `.material` hold it once, and an edited material shows at once
  (`voxel_component::ground_look`).
- The ready-made worlds name the pack **Ground Textures** (Tools > Starter Content, or the Terrain panel's
  button while the project lacks them): 12 CC0 Poly Haven textures, 138 MB, pinned by SHA-256, made into
  `assets/ground/<Name>.material`. Until it is added those worlds draw in plain colours, as before.
- Old levels' `appearance_parameters` (one JSON text) become list entries for what differs from the built-in
  looks, when the level loads (`voxel.appearance_to_materials`).
