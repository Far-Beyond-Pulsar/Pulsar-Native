# Foliage volume plan: one component for all foliage

Phases V1 to V4 are built (see "As built" at the end, which also says what is not and what has not been run); the text
before it is the design. Decision (user, 2026-12-09): the old foliage component and the stored
foliage layer become ONE component, a foliage volume, that is editable, holds millions of plants as packed
cell records, and draws meshes, blades and more. No old component stays. Virtual geometry is opt-in per
volume (`virtual_geometry`, default off) with `smart_parts` (default off) under it; a volume's settings apply
to every plant type in it. Storage and GPU path: `.agents/FOLIAGE_STORED_PLAN.md` (read it first; this plan
changes its component, not its file format or passes).

Decided by the user (2026-12-22), and overriding the text below where it differs:
1. One component type for grass and tree meshes. A level may hold one volume or several (grass in one, trees
   in another); nothing may assume a single volume.
2. No alias for the old class names. The user migrates levels by hand. An old name is an unknown component:
   the level loads, saves its data unchanged, and the properties panel passes it over.
3. A level saved with the new component does not open in older editors; the editor keeps one copy of the
   level before the first such save.

## 1. Audit (what exists, with evidence)

Paths are under `plugins/vendor/foliage/` (the Plugin_Foliage submodule) unless stated.

### Classes (three, registered in `src/runtime.rs:19-23`)

| Class | Defined | Stores | Notes |
|---|---|---|---|
| `FoliageComponent` | `component/src/foliage/component.rs:20-34` | six sub-props: `general` (enabled, density, seed, `kind: FoliageForm` Blade or Block; `sub_props/general.rs`), `placement` (height/width/slope/altitude ranges, `layer_extent`, `has_infinite_extent`, `grows_on`; `placement.rs`), `tufts`, `wind` (own wind, `use_global_wind`), `interaction`, `rendering` (two_sided, casts_shadow, 4 LOD distances, colour, roughness, metallic, ground_colour; `rendering.rs`) | ONE plant type per component, procedural only (GPU places blades around the camera, nothing stored). Derives `FoliageSourceRow` (`component/src/lib.rs:62-80`, buffer `foliage_sources`) joined by `feature/place/src/scene_rows.rs`. The layer is a world-aligned square centred on the owner (`layer_extent`), shared by all types: "types share layers and one wind applies to all" (`ledger.toml`, FoliageComponent disposition) |
| `StoredFoliageComponent` | `component/src/stored.rs:25-80` | `file`, `enabled`, `virtual_geometry`; skipped: `asset`, `key`, GPU columns `instances`, `cells`, `type_params`, `layer_flags`, `type_geometry`, `types`, `cell_edge` | The whole file is decoded on a worker (`stored.rs:load`) and held as `Arc<[..]>` copies, one GPU copy interned per content key (`content_id = "key"`). Read-only: no write path back to the file, no edit API |
| `WindComponent` | `component/src/wind.rs` | direction, speed, gusts | Level singleton (`src/runtime.rs:84-95`, `LevelSingletonRegistration`), World Settings section (`src/editor.rs:44-58`), read by water (`water/tests/scene_rows.rs:266`, `water/component/src/component.rs:13`). Not foliage data: it stays (see section 3) |

`FoliageKind` (`api/src/gpu_types.rs:457-473`) has Blade, Card, Mesh, Block. `FoliageForm` exposes only Blade
and Block. Nothing outside `gpu_types.rs` produces or reads `Card` or `Mesh` (grep over `plugins/vendor`),
so they are dead variants (verify `mesh_or_impostor_id` has no reader before deleting).

### How blades are placed and drawn

`FoliagePlacePass` (`feature/place/src/pass.rs`, 2131 lines): an 8 m tile ring around the camera
(`FOLIAGE_TILE_SIZE_METERS`, `api/src/lib.rs:143`) kept resident in a GPU arena; placement runs only for tiles
entering the ring (`cs_place`), then tile cull, 4x4 cluster cull, per-LOD compaction and four indirect draws;
`FoliageGBufferPass` (`feature/gbuffer/src/lib.rs`) draws them (`foliage.blades_drawn`,
`api/src/stats.rs:6`). Blocks use the same path with `FoliageBoxesPass`. Types come from
`foliage_types`/`foliage_layers`/`foliage_wind` rows. This is a separate path from stored plants (the stored
cull and expansion are `feature/place/src/stored_pass.rs`, `stored_expand.rs`, `stored_vg.rs`).

### Stored plants

Format `api/src/stored.rs` (16-byte `StoredInstance`, 32-byte `StoredCell`, type table of mesh asset + material
JSON + radius + height, FNV checksum), edits: none. Far path: cull, expand, impostor drawer
(`FOLIAGE_STORED_PLAN.md`, slices 4-5). Near path: VG run built but without its geometry provider; with the
flag off the cull lists every plant FAR at every distance (`feature/place/shaders/stored_cull.wgsl:166-178`:
a NEAR plant is demoted to FAR unless the layer asked for VG and the type's geometry is resident). So with
`virtual_geometry` off, a tree inside the switch distance is an impostor, never geometry. That is a gap the
plan below fixes (section 4).

### How levels reference them

A level object with a component entry `{class_name, data}` (`stored_level.rs:add_layer`: one empty object
named "Stored foliage" with `StoredFoliageComponent {file, enabled, virtual_geometry:false}`). Old forest
levels store one object per tree: no parent/children/props, exactly one `StaticMeshComponent` with
`virtual_geometry` and `impostor` both true (`stored_level.rs:extract`, the test of a "plant object").
`component/examples/convert_level.rs` rewrites such a level (162,055 plants converted, 1.6 km; 3 km and 10 km
levels are slice 6, not done). Voxel meadows create `FoliageComponent` by class-name string
(`voxel/component/src/others.rs:19`, `presets.rs:118-121`, six components on a Meadow object per
the voxel plugin's `docs/voxel-system.md`).

### Editor today

`editor/src/level_editor/`: the Foliage tool mode (`mod.rs:52-97`), a palette of sets and members saved in the
level's editor section (key `foliage_sets`, `foliage_sets.rs`, `mod.rs:121-139`), a brush struct
(`brush.rs`) and a panel (`panel.rs`, 1053 lines). `on_pointer` returns `PassThrough`
(`mod.rs:87-93`) and the panel only edits state: **painting and erasing write nothing today**. The inspector
edits `FoliageComponent` through its reflected properties; nothing edits `StoredFoliageComponent` plants. The
brush mirrors the old component's sub-props one to one (`brush.rs` header comment), so it is the old model's
editor and goes with it.

### Blast radius (grep of `FoliageComponent|StoredFoliageComponent|WindComponent`)

- This plugin: `src/runtime.rs`, `component/src/{lib,stored,stored_host,stored_level,wind}.rs`,
  `component/src/foliage/*` (component, mapping, runtime, scene_props, sub_props/*), `component/examples/convert_level.rs`,
  `api/src/host_rows.rs`, `feature/place/src/{stored_vg,wind}.rs`, `editor/src/level_editor/{brush,wind}.rs`,
  `examples/foliage_demo.rs`, `tests/scene_rows.rs`, `ledger.toml`.
- Other plugins: voxel (`component/src/others.rs`, `presets.rs`, `examples/water_world.rs`,
  `tests/{meadow_foliage,presets,voxel_example_levels}.rs`, `tools/voxel_editor_harness.rs`); water (reads
  `WindComponent`: `tests/scene_rows.rs`, `component/src/component.rs`).
- Host tests: `plugins/installed/tests/{render_acceptance (lines 1124-1150, 2404-2420, 2516-2621, 4299-4324),
  absent_plugins, level_editor, zz_stored_bench}.rs`; `crates/editor/ui_level_editor/src/core/scene_edit/tests/level_rules.rs`
  (WindComponent only).
- Docs: `.agents/FOLIAGE_STORED_PLAN.md`, the voxel plugin's `docs/voxel-system.md`, the plugin's `AGENTS.md`/`README.md`.
- The SceneDB closure ledger rows in `plugins/vendor/foliage/ledger.toml` (`FoliageComponent`,
  `WindComponent`, schema `FoliageComponentGpuMirror`) and a row for any new class (checked by `cargo test -p scene_inventory`).

### How the editor edits scene data (the seam to reuse)

- Edits are `SceneCommand`s run by `execute_command` (`ui_level_editor/src/core/commands/executor.rs`); undo is
  whole-object before/after capture (`core/scene_edit/history.rs`: `SceneHistoryDelta`, restore in place).
  That is too big for a plant array.
- The plugin seam for big edits already exists: `extend::ExtensionUndo` (`extend/commands.rs`:
  `label`, `undo`, `redo` on `SceneDomain`) committed by `SceneDomain::commit_extension_edit`
  (`state/scene.rs:382`), and `extend::Interaction` (`extend/mod.rs:453-480`) for a stroke that spans frames
  (finished before undo, one undo step when done). The voxel sculpt journal is the working example:
  `plugins/vendor/voxel/editor/src/level_editor/journal.rs` (`VoxelEditJournal: ExtensionUndo`, committed at
  `state.rs:273`); its save hook is `extend::SaveHook` (`extend/mod.rs:397-405`), and editor-only sidecar data is
  `extend::EditorData`.
- A tool mode (`tool_modes/mod.rs:207-`, `ToolMode::on_pointer`, `brush_cursor`, `toolbar_controls`) gets
  pointer events and a ray; the viewport has a picking index (`engine_backend/.../helio_renderer/interaction*.rs`)
  that selects scene entities. Stored plants have no entity, so they are not in it (stored plan: "no selection").

## 2. Target model

### One component: `FoliageVolume`

Replaces `FoliageComponent` and `StoredFoliageComponent` (one class, `FoliageVolume`, category Rendering,
`scene_store`). It sits on any object; the object's transform places it (translation, yaw and uniform scale
only; a volume with pitch or roll is refused with a finding).

```text
FoliageVolume
  enabled
  bounds            half extents (x, z; y from plants) or Infinite (procedural-only volumes, as has_infinite_extent today)
  storage           none | Embedded (JSON/binary in the level, <= 65,536 plants) | File (project-relative `.foliage`, beside the level)
  plants[]          PlantType: id (stable u16, the file's type index), name, kind (a PlantKind id string), kind settings
  render            virtual_geometry (default false), smart_parts (default false, only used when virtual_geometry),
                    impostor switch override (none: project setting), cull_distance, density_scale (0..1), casts_shadow
  wind              use_global_wind, own wind (what the old `wind` group held), applies to every plant type
  interaction       interactor radius/stiffness (blades), as the old `interaction` group
  placement         procedural rules (below), seed
```

Volume `render`, `wind` and `interaction` settings apply to every plant type in it (user decision). A
per-type override exists only for what is intrinsic to a kind (a mesh type's material overrides, a blade type's
height range, colour, tufts); there is no per-type `virtual_geometry`.

Plant storage is the existing format (`api/src/stored.rs`) extended, not replaced:

- Plants are volume-local (cell grid origin at the volume's origin; the layer transform is applied in the cull,
  closing the "world space, no layer transform" gap of the stored plan). A volume moved in the editor moves its
  plants for free; the file does not change.
- Format v2: the type table holds `(kind id, params blob)` instead of `(mesh, materials, radius, height)`; v1 files
  read as kind `mesh` (migration at decode, section 4 of this plan's migration). The record is unchanged
  (`kind` is the type index; `variant` seeds blade/tuft variation).
- Small volumes: `Embedded` writes the same bytes base64 inside the level's component data so a hand-made
  10-plant clump needs no file. Above the cap the editor moves it to a file (one command, undoable).

### Plant kinds: "meshes, blades and more" through one seam

A plant kind is a registration, not an enum case in core or in the component:

```text
PlantKindRegistration { origin, id: "mesh" | "blades" | "blocks" | ..., settings: type-info of the kind's settings struct (Reflectable),
                        default_settings, representation: how a type of this kind draws, placement: which placement modes it supports,
                        gpu: how its types become rows (derive), editor: palette entry factory (optional, editor feature) }
```

- Defined in `foliage_component` (the owner) with `pulsar_plugins::registration!`, iterated with
  `registered::<PlantKindRegistration>()`; every registration carries `origin: pulsar_plugins::origin!()`.
  Core and the editor shell name no kind (they already name none; the layer gate's `kind-names.txt` does not grow).
- The foliage plugin registers three kinds from its root crate: `mesh` (a mesh asset + material overrides; stored
  cells; impostor, classic near, optional VG), `blades` (the procedural GPU blades of today's `FoliageForm::Blade`,
  with tufts, lean, curve, tip colour, `grows_on`), `blocks` (voxel grass cubes, `FoliageForm::Block`).
  `FoliageKind::Card`/`Mesh` (dead) are deleted.
- Procedural kinds (`blades`, `blocks`) have no stored plants: their type rows come from the volume's `plants[]`
  (one row per type, as today one per component) and the existing tile-ring placement runs inside the volume's
  bounds. Stored kinds (`mesh`, and later `card`, `rock`, ...) place from cells. One volume may mix both: a forest
  volume holds pine and birch (`mesh`, stored) over a grass type (`blades`, procedural).
- Another plugin adds a kind by registering one; it needs the registration type, which lives in the foliage
  component crate. That is a plugin-to-plugin dependency the gate must allow; see open trade-off 9.

### Placement: painted, scattered, procedural, explicit

- **Explicit** (stored): the cells are the truth; every plant exists as a record. What paint, scatter, import
  and the converter produce.
- **Procedural rules** (`placement`: density, slope range, altitude range, `grows_on`, height/width ranges):
  evaluated by the GPU for procedural kinds (as today) and by the editor's scatter tool for stored kinds (the
  rules run on the CPU over the ground, once, and write records). A stored volume never re-runs rules at load.
- A volume with `storage: none` and only procedural types is today's `FoliageComponent` exactly.

## 3. Editing (no per-plant objects)

Editing works on cells. A plant is never a scene entity.

- **Edit buffer.** The open volume keeps a `PlantEdits` journal over the base file: a sorted map `cell coord ->
  CellOverlay { added: Vec<StoredInstance>, removed: bitset over the base cell's records, moved/changed: id -> record }`.
  The base `Arc<[StoredInstance]>` and its interned GPU copy are untouched while editing; only touched cells
  are rebuilt. A cell that is edited becomes `cell_view = base minus removed plus added` for upload.
- **Upload.** An edited cell is written to the GPU through `FrameUploads` as a patch of its own instance range
  (cells are contiguous; a cell whose count grows is appended to a spare tail region and its `StoredCell.first`
  moves). Cost scales with edited cells, not with the volume. The volume's content key stops being the file
  checksum while dirty (`dirty_revision`), so the interned base copy is not re-uploaded. A compaction, run
  on save or when the tail passes a threshold, rebuilds the columns on a worker task.
- **Tools** (Foliage tool mode, kept; rewritten over the volume): Paint (stamp types by the palette set with
  brush radius, density, scale/yaw/tilt rules, align to ground, min spacing so strokes do not stack), Erase (by
  type filter and density), Scatter (fill the volume or a region by the placement rules), Select region
  (box or brush; selection is a set of cells plus a predicate, not ids), Move/rotate/scale/delete the selected
  region as a group (group transform applied to the records on commit), Replace type, Reseed. Ground comes from
  the existing ground raycast the brush used (voxel and mesh ground through the ground protocol, `api/src/ground.rs`).
- **Per plant vs per cell.** Editable per plant: delete, move, rotate, scale, type, variant, by clicking a plant
  (the tool resolves the nearest record under the cursor from the brush ray by testing cells then records on the
  CPU; no GPU picking id). Editable per cell: bulk delete, clear, bulk replace type, density thinning, group
  transforms, import/export. Not editable: the cell grid itself (edge is fixed per volume; changing it is a
  rebuild command).
- **Undo and redo.** One `ExtensionUndo` per stroke or command (`PlantEditJournal { volume, entries }`, modelled
  on `VoxelEditJournal`). Each entry is a per-cell reverse delta (`cell, removed ids, added records`), so undo of
  a stroke over 5,000 plants stores bytes proportional to the stroke, not the volume. The stroke is an
  `extend::Interaction` so a stroke in progress is finished before undo. Memory of the journal is capped
  (`engine_fs::disk_budget` does not apply, it is memory); older steps beyond the cap are dropped, as the
  voxel journal's rule does (check its cap and reuse it).
- **Save.** `extend::SaveHook` runs before the level save: writes the base plus overlays through the format's
  encoder to `<file>.tmp`, fsyncs, renames over the file (so a crash leaves the old file), then makes the
  overlays the new base and clears the dirty state. Embedded volumes write their bytes into the level data.
  Level save without `Save` of the file does not happen: they are one save (the hook), so a level never
  points to a stale file. Autosave and the editor's dirty flag read `dirty_revision`.
- **Large files.** Encoding is streamed by cell (the cell table is small; records are copied cell by cell), so a
  4 M-plant file (64 MB) saves in tens of milliseconds of I/O and does not hold two copies in memory beyond the
  edited cells. Decoding stays on a worker (`stored.rs:load`).
- **Inspector.** The inspector edits the volume's reflected properties (bounds, render, wind, plants[] kind
  settings). A plant-count readout and per-type counts are a read-only summary row, not a list of plants
  (`VirtualRows` is for lists; use it only for the type table).
- **Selection and gizmo.** The volume object is selected and gizmoed as any object (move/rotate/scale moves the
  whole volume). Plant selection is tool-local (above), with a highlight drawn by the tool's brush cursor/overlay
  (a debug overlay through `extend::viewport`), not through the selection mask (stored plan: no selection mask
  for stored plants; adding one is a rendering phase, see trade-off 8).

## 4. Migration and deletion

### Loading old levels

- **No class alias** (decision 2). A record naming `StoredFoliageComponent` (or, once V2 removes it,
  `FoliageComponent`) stays an unresolved component. To migrate by hand, rename the record's `class_name`
  to `FoliageVolume`; the stored layer's data (`file`, `enabled`, `virtual_geometry`) is the same.
- **One copy before the new class** (decision 3): see "As built".
- **Old per-object tree levels.** `stored_level::extract` is promoted to the editor command "Convert trees to a
  foliage volume" (selection or whole level; undoable as one command), and the example `convert_level` stays as
  the batch tool over the same function (it adds the `FoliageVolume` object instead of `StoredFoliageComponent`).
  The "plant object" test stays (one `StaticMeshComponent`, `virtual_geometry` and `impostor` true) but the
  converter takes the criterion as input (a level whose trees have `impostor` false is not recognised today).
- **Voxel.** `others::FOLIAGE` and the meadow preset write a `FoliageVolume` with `blocks` types through the
  world registry's class name and properties (voxel links no foliage crate): the property paths change from
  `kind` to `plants[i].kind`. This is a change in a second repository (voxel).

### Deleted list (each phase removes its part; nothing stays "for now")

Plugin_Foliage repository:

- `component/src/foliage/component.rs`, `mapping.rs`, `runtime.rs`, `scene_props.rs`, `mod.rs` and
  `sub_props/{general,placement,rendering,wind,tufts,interaction}.rs`: the sub-props become the volume's
  `blades`/`blocks` kind settings (moved, not copied; `FoliageForm` goes).
- `component/src/stored.rs`'s `StoredFoliageComponent` (the loader, binding and `content_key` move to the volume).
- `FoliageComponent` and `StoredFoliageComponent` from `src/runtime.rs:19-23`, the two `AnimatedContentRegistration`s
  keyed to `FoliageComponent` (replaced by one keyed to the volume), and the stored plan's `geometry_wants` on the
  old class.
- `api/src/gpu_types.rs`: `FoliageKind::Card`, `FoliageKind::Mesh`, `mesh_or_impostor_id` if unread.
- `editor/src/level_editor/brush.rs` (`FoliageBrush`, `FoliageDomain`'s old fields), `foliage_sets.rs` (the sets
  become palettes of `plants[]` entries saved with the volume, not in the level's `foliage_sets` editor section;
  the `EditorData` registration at `src/editor.rs:25-30` goes after the palette migrates), and the panel's
  brush and erase-density plumbing.
- `ledger.toml` rows `FoliageComponent`, schema `FoliageComponentGpuMirror` (new rows for `FoliageVolume`).
- Tests rewritten, not loosened: `tests/scene_rows.rs`, `feature/place/tests/*` that construct the old
  component, `examples/foliage_demo.rs`.
- Docs: the "Seams that assume one level object per instance" and "Open" lists of `FOLIAGE_STORED_PLAN.md`
  updated; the plugin's `AGENTS.md`/`README.md` crate table; this plan marked as built.

Other repositories / Pulsar-Native:

- voxel: `component/src/others.rs:19`, `presets.rs:118-121`, `tests/{meadow_foliage,presets,voxel_example_levels}.rs`,
  `tools/voxel_editor_harness.rs`, `examples/water_world.rs` (uses `host_rows::FoliageTypeComponent`, check).
- `plugins/installed/tests/render_acceptance.rs` (four foliage tests), `absent_plugins.rs`, `level_editor.rs`,
  `zz_stored_bench.rs` (queries `StoredFoliageComponent`), its `docs/voxel-system.md`.

`WindComponent` stays: it is the level's wind, read by water, and not foliage data. It keeps its crate and
registration. (If the user wants it folded into the volume, the water plugin loses its source: not proposed.)

## 5. Rendering interaction

Each plant of a volume is classified once per frame by the cull (`stored_cull.wgsl`); the volume's `render`
settings are its layer flags (one word a volume, already the design: `foliage_stored_layer_flags`).

1. **Impostors, always.** Every stored plant is drawable as an impostor at every distance (slices 5a/5b, built,
   never run on the GPU). Unchanged. The layer transform and frame origin are added to the cull and expansion
   (known gap).
2. **Near geometry with `virtual_geometry` off (to build).** Today a plant inside the switch distance is listed
   FAR when the flag is off, so near trees are flat impostors. Needed: a **classic near drawer**. The cull keeps
   `CLASS_NEAR` for plants inside the switch distance whether the flag is on or off; a flag-off NEAR plant goes to
   a foliage `Phase::GBuffer` drawer: the expansion writes per-mesh indirect draws (one draw per (type, section),
   instance rows = transform + material slot) over the shared mesh pools; the geometry comes from the meshes'
   provider that does not yet exist (`owned_geometry`, stored plan "Not done"), here asking for the **classic**
   mesh/section rows and not the VG asset. Same dissolve band as the VG path (`mesh_dissolve_level`). This path
   is bounded by what is inside the switch distance (a few thousand plants at the 3060 target), so it does not
   need clusters. VG replaces it per volume when `virtual_geometry` is on and the asset is resident; if not
   resident the plant falls back to the classic drawer, not to an impostor (fixes the stored plan's "nothing draws
   until `vg_asset_ready`").
3. **VG path (`virtual_geometry` on).** As built in slice 7. `smart_parts` on: the volume asks the meshes' host
   for the smart-parts form of each type's `.vgeo` (leaf/branch prototypes instanced; `VG_SHAPE_FIDELITY.md`
   groundwork); the full mesh stays for close views and impostors always bake from the full mesh. Off: today's
   geometry. Cook per mesh asset; the volume only chooses whether it is drawn. `smart_parts` with
   `virtual_geometry` off is ignored and shown greyed in the inspector.
4. **Blades.** Unchanged pass, fed by the volume's procedural types (one type row per type; volume wind and
   bounds in the layer row). Several volumes: each is a layer row; the wind rule becomes "volume wind if it opts
   out of global, else global" per layer (removes "one wind applies to all foliage", a limit in `ledger.toml`).
5. **Shadows.** Sun shadows of stored plants are out of scope in the stored plan. Keep that for phases below
   except impostor shadows from the atlas (one shadow list entry per type, not per plant), flagged as a later
   phase (P7). Blades keep `casts_shadow`.
6. **Ray scene (optional).** Per `FOLIAGE_STORED_PLAN.md` "Optional ray traced far plants": one proxy BLAS per
   resident cell, one TLAS instance per cell. A volume setting `ray_traced` (default off) opts in; not part of
   this component's phases except reserving the setting name (no, not reserved: added when built, to avoid a dead
   setting).
7. **Stats.** `foliage.stored.*` counters (stored plan) plus `foliage.volume.*`: plants listed by class, edited
   cells, upload bytes per frame, journal size.

## 6. Phases and gates

Each phase ends compiling with its tests, deletes what it replaces, and leaves the level load path working for
every level that existed before it.

| Phase | What | Deletes | Gate |
|---|---|---|---|
| V0 | Land the stored plan's open items first: first GPU run of the 10 km level draws impostors (layer-row fix is written, unrun), layer transform and frame origin | nothing | the user's run of the 1.6 km and 10 km levels shows the forest; `foliage.stored.listed > 0`; render regression suite unchanged |
| V1 | `FoliageVolume` class with the `mesh` kind only: fields of `StoredFoliageComponent` + `plants[]`, `bounds`, `render`, `wind`; format v2 reader (v1 reads as `mesh`); ledger row | `StoredFoliageComponent` | stored tests ported; v1 file loads; a level naming the old class loads and keeps its data; `just arch`, `cargo test -p one_owner scene_inventory installed_plugins` |
| V2 | `PlantKindRegistration` seam and the `blades`/`blocks` kinds: the procedural types read from `plants[]`; voxel repository moved to the new class; render acceptance foliage tests ported | `FoliageComponent`, `foliage/*`, `FoliageForm`, `Card`/`Mesh` kinds, old sub-props, `scene_props`, `mapping` | `render_acceptance` foliage tests pass unchanged in assertion; voxel meadow tests pass; pass lists (`plugin_pass_lists`) unchanged; `render-regress` foliage cases identical within tolerance |
| V3 | Classic near drawer and the meshes' classic-geometry provider (flag off draws geometry near; VG fallback to it) | the demote-to-FAR rule at `stored_cull.wgsl:177-178` | software-adapter GPU test (near plants in the right class and draw); harness run 1.6 km at 4090 (the user reads the result): near trees geometry, far impostors, dissolve band without holes |
| V4 | Edit core: `PlantEdits` overlay, cell patch upload, `ExtensionUndo` journal, save hook with atomic file write, `dirty_revision` | `foliage_stored_instances` whole-file-only mirror assumption | unit tests (overlay merge, journal undo/redo round trip, atomic save), software-adapter test (patched cell draws), save/reload byte equality |
| V5 | Tools: paint, erase, scatter, select region, group transform, replace type; palette in the volume; the Foliage mode over the volume | `brush.rs`, `foliage_sets.rs`, `FOLIAGE_SETS_KEY` editor data, `FoliageDomain` old fields | editor checks (below); a stroke of 5,000 plants undoes and redoes; 1M-plant volume paints at editor frame rate |
| V6 | Converter command "Convert trees to a foliage volume", batch tool update, the 3 km and 10 km conversions; blades shared wind rule per volume | `convert_level` output of the old class | converted levels draw like the originals in a before/after capture; load time and memory measured (stored plan slice 6) |
| V7 | `smart_parts` wiring (needs the cook; see `VG_SHAPE_FIDELITY.md`), impostor shadows, optional ray scene | the stored plan's "Excluded in v1" rows as each lands | per feature |

## 7. Risks

- **Class rename breaks level files and scripts.** Scripts calling `FoliageComponent` by class name
  (`world_registry` by name) stop working; there is no alias. Mitigation: grep of project
  scripts at V2, and a clear error naming the new class.
- **Edit overlays fight the interned GPU copy.** Content-interned write-once columns (`mirror = Once`) assume the
  base never changes. Patching in place needs a per-volume mutable mirror; V4 must prove the interning is not
  invalidated for other holders (two volumes of one file: copy on first edit).
- **Format v2 migration of a 4 M-plant file** is a rewrite of the type table only (records unchanged); verify
  the checksum covers the new table and a v1 reader refuses v2 clearly.
- **The plugin-to-plugin registration dependency** (a kind from another plugin) may not pass the layer gate.
- **Procedural and stored in one volume** share bounds and wind but use two cull systems; the volume must not
  double-count (cost) or double-draw an overlapped type; kinds must be disjoint by type id.
- **Journal memory** for long sessions; capped, oldest dropped.
- **No GPU run of any stored pass yet** (stored plan, "Not verified"): V0 is a hard prerequisite, not optional.
- **The picking cost** of resolving a plant under the cursor on the CPU in a 4 M volume: bounded by cell then
  record scan (a ray crosses tens of cells); must stay under a frame; measure at V5.

## 8. Open trade-offs (confirm each separately)

Each is a yes/no. Recommended answer first.

1. One volume holds both procedural types (blades) and stored types (meshes), sharing bounds and wind. Yes
   (recommended); no means two volume classes.
2. Old class names load through a migration alias. Decided: no alias (decision 2).
3. Levels saved by the new editor cannot be opened by an older editor. Decided: yes, one copy is kept
   (decision 3).
4. Voxel meadows move to `FoliageVolume` `blocks` types, a change in the voxel repository and its tests. Yes
   (recommended); no keeps a second grass component, which contradicts "no stale old components".
5. The foliage palette (sets and members) moves into the volume and the level-file `foliage_sets` section is
   dropped after migration. Yes (recommended).
6. Volumes accept only translation, yaw and uniform scale (a tilted volume is refused with a finding). Yes
   (recommended; keeps the cell grid axis aligned, cull math cheap).
7. When `virtual_geometry` is on and a type's geometry is not resident yet, its plants draw with the classic
   near drawer, not as impostors. Yes (recommended).
8. Stored plants stay out of the selection mask and the ray scene in this plan (tool-local highlight only; ray
   scene only as the optional later phase). Yes (recommended).
9. A plugin that contributes a plant kind depends on the foliage component crate's registration type (a
   plugin-to-plugin edge), pending the layer gate's answer. Yes; no means the registration type moves to a new
   `foliage-kinds-api` crate that may not hold the inventory collector, so kinds could only be registered
   through the host's registry (more work).
10. `WindComponent` stays a separate level singleton (not folded into the volume), because water reads it. Yes
    (recommended).
11. Embedded storage for volumes up to 65,536 plants inside the level file (above that, a file beside the
    level). Yes (recommended); no means a file always.
12. The format's cell edge stays fixed per volume (128 m default), and changing it is a rebuild command. Yes
    (recommended).
13. Plants are not individually pickable by the viewport's picking index; clicking a plant resolves on the CPU
    from the brush ray inside the Foliage tool only. Yes (recommended).
14. `Card` and `Mesh` kinds are deleted from `FoliageKind` as dead code (cards come back as a plant kind when
    someone builds them). Yes (recommended).
15. The converter's plant test stays strict (one `StaticMeshComponent`, `virtual_geometry` and `impostor` true) with
    the criteria as parameters; levels whose trees do not match need an explicit flag. Yes (recommended).

## 9. Verification plan

- **Gates per phase:** `just arch`, `cargo test -p one_owner`, `cargo test -p scene_inventory`,
  `cargo test -p installed_plugins`, the plugin's tests (`helio-foliage-api`, `foliage_component`,
  `helio-pass-foliage-gbuffer`, `helio-pass-foliage-place`), clippy on touched crates, no new warnings, WGSL
  validated by naga before the user builds (`shaders_validate.rs` extended). No cargo is run by this plan's
  author; each phase's implementer runs them and reports.
- **Render regression:** `just render-regress` (`.agents/RENDER_REGRESSION.md`): the foliage cases must stay inside
  their stored tolerances at V2 (blades unchanged); add cases for a stored volume (impostors only; near classic;
  VG on) at V3 with references refreshed once and reviewed by eye.
- **Harness runs** at 1.6 km, 3 km and 10 km (`zz_stored_bench.rs` and the forest harness): load time, memory
  (VRAM Map, `.agents/VRAM.md`), frame time with pipelined interleaved A/B against the baseline exe, counters
  `foliage.stored.*`. Targets from the user: 4090 at 90 fps minimum (impostors only, VG off); 3060 at 60 fps at
  1440p for the forest. Single readings are not evidence (alternate and average). A 3 km level resets the GPU
  today (`forest-3km` note): do not load it unasked.
- **Editor checks** (the user runs the app; a real window via high-res capture only when allowed): create a volume,
  paint 5,000 plants, undo/redo, erase, scatter over a region, move the volume and see plants follow, save,
  reopen and compare, convert a per-tree level, open an old `FoliageComponent` level and an old
  `StoredFoliageComponent` level and see the same picture, save and reopen, with the plugin disabled and
  enabled (`absent_plugins`).
- **Unit tests to write before UI:** overlay merge over a base file; journal undo/redo round trip over random
  strokes (property test); atomic save with a failure injected between write and rename; v1 file reads as
  `mesh`; a level naming an old class keeps its data through load and save.
- **Not verifiable by this plan:** any GPU result (the stored passes have never run on a real GPU), editor
  feel, the VG provider, `smart_parts`.

## Report (helio-architecture)

- **Design:** one `FoliageVolume` in the foliage plugin (owner: `plugins/vendor/foliage/component`); kinds through
  one registration seam; edits as a cell overlay and `ExtensionUndo`/`SaveHook`/`Interaction` (all existing editor
  seams); render settings as layer flags the stored cull already reads.
- **AAA comparison:** large-world engines keep scattered foliage as chunked instance data with brush edits as
  per-chunk deltas and hierarchical culling over the chunks (published GDC talks on instanced foliage and
  hierarchical instanced meshes); ours stores 16 bytes a plant and culls on the GPU by cell then plant. Where it
  can fall short: per-plant selection and shadows (phased, trade-off 8, V7). Scales with edited cells, visible
  cells and the switch distance, not with the plant count.
- **Deleted:** section 4's list.
- **Verified:** nothing built or run; code read: `component/src/{foliage,stored,stored_level,lib,wind}.rs`,
  `src/{lib,runtime,editor}.rs`, `editor/src/level_editor/{mod,brush,foliage_sets}.rs`, `api/src/{stored,gpu_types,components}.rs`,
  `ui_level_editor/src/extend/{mod,commands}.rs`, `core/scene_edit/history.rs`, the voxel journal's header and
  `others.rs`. Not read in full: `feature/place/src/pass.rs`, `feature/gbuffer/src/lib.rs`, `panel.rs`, the
  picking index, the voxel journal's memory cap.

## Addendum (user, 2026-12-09): shrubs and other classes as their own volumes

Shrubs, bushes and similar plants are their own foliage volumes (the same `FoliageVolume` class, one volume per
category), so each category carries its own settings (`virtual_geometry`, `smart_parts`, density, impostor
settings). The converter gets an option to split a level's plant types into several volumes by category
(trees / shrubs / ground cover), by mesh path rule or by type size. Settings apply to every plant type of
the volume. Acceptance bar for the whole system: full lighting (shadows, GI, reflections as the project
configures them), stable frames (no flicker), and every tree drawn, at 120 fps on the 4.16 million plant 10 km map.

## As built

### V1 (2026-12-22, not yet compiled or run)

The user's three decisions above are built for the stored (`mesh`) plants; the other items of section 8 are
still recommendations.

- `StoredFoliageComponent` is now `FoliageVolume` (`component/src/stored.rs`), with the same fields (`file`,
  `enabled`, `virtual_geometry`), GPU columns, buffer names, loader, binding and asset kind. A level holds
  any number of volumes.
- Format: `StoredFoliage::decode` reads version 1 and version 2. Version 2's type table entry is
  `kind id (text), blob length (u32), blob`; the `mesh` blob is a version 1 entry. Any other kind refuses
  the file. `encode` writes version 1 where every plant stands upright, so older builds read it, and version 3 (version
  2's table, plus the cells' `StoredForm`) where one leans, hangs, is stretched or mirrored (stored plan, "File format").
- No alias. A record of the old class is an unresolved component: the level loads in the editor and the game,
  saves the record unchanged, the properties panel shows no card for it, and the editor's load logs one
  warning per unknown class. The same holds for `FoliageVolume` while the plugin is disabled.
- The copy: the foliage root registers `FoliageVolume` as a class older editors cannot read
  (`pulsar_class::records::NewerFormatClassRegistration`, generic). The first editor save that puts it into a
  level file that had none first copies that file to `<level>.bak`; one copy per level, an existing one is
  kept, and a copy that cannot be made stops the save. A level written by hand or by `convert_level` with the
  class already in it gets no copy.
- Not added, because nothing would read them yet: `plants[]`, `bounds`, `render` (beyond the flat
  `virtual_geometry`) and `wind`. Each is added with the phase that reads it.

### V2, grass in the volume (2026-12-25, type-checked, not run)

- `FoliageComponent` is gone. `FoliageVolume.plants` holds up to `FOLIAGE_VOLUME_PLANT_TYPES` (8) procedural
  `PlantType`s: a `kind` (a registered `PlantKindRegistration`: `blades`, `blocks`; `mesh` is the stored plants)
  and the old class's `general`, `placement`, `tufts`, `wind`, `interaction` and `rendering` sub-properties.
  Wind and placement stay per type, not per volume.
- The source row is one column of 8 type records on the volume (`FoliageSourceRow`, `derived_row!`); the Helio
  row join reads several records from one row (`RowTable::records`), so the tables behind it did not change.
- No alias: a `FoliageComponent` record is unresolved and draws nothing. The example voxel levels are rewritten.
- `GpuFoliageType.mesh_or_impostor_id` keeps its place in the row and is unused; the unused `Card` and `Mesh`
  values of `FoliageKind` are gone.

### V3, the brush's palette (2026-12-25, type-checked, not run)

The level-wide `foliage_sets` palette, its editor-data key and `brush.rs` are gone (a level that saved one
keeps the entry and nothing reads it). The brush puts down the meshes the volumes' files hold; how each is
scattered is `FoliageVolume.brush_rules` (mesh, density per 100 m², scale range, random yaw, align, ground
offset), saved with the volume and edited in its inspector. The panel holds only the tool, its size and which
meshes a stroke leaves out. Sets (named groups of meshes) have no successor.

### V4, editing (2026-12-25, not yet compiled or run)

- `helio_foliage_api::stored_edit`: `PlantEdits` over a base layer (removed, moved and added plants;
  `remove`/`restore`/`place`/`add`) and `apply_mapped`, which packs again only the squares an edit reaches,
  copies every other cell's records and says where each plant stands. A plant has a number no edit changes
  (`PlantNumbers`); it is the sub-object handle, so selections and undo steps survive edits and saves.
  At most `MAX_EDITED_PLANTS` placements are held.
- `foliage_component::stored::edit`: the volume's edits. The arrays get a content key of their own (the
  file's again once nothing is changed). `SubObjectFns.apply` is set, so the existing Delete key, gizmo
  and undo history edit stored plants. `save_edits` is the level's save hook (`foliage.plants`), writing
  through `virtual_fs::write_file_atomically`. A file that changes on disk drops unsaved edits with a
  warning. Two volumes of one file edited apart: only one is written, with a warning.
- The Foliage mode's erase tool removes plants under the brush (radius and erase density); a stroke is one
  undo step (`foliage.stroke` interaction).
- Undo memory: a step holds handle ranges, not plants, and the history keeps 32 steps.
- Upload: an edit leaves every other cell's records in place (`StoredFoliage::keep_places`; a cell that
  outgrows its place goes to the end) and the instance and cell columns are `#[gpu(patch)]`, so SceneDB
  writes the 1 KiB blocks that differ (`InternedVarLenPool::set_patchable`). The first edit of a file
  several volumes draw, and growth past a column's room, upload the column whole. Saving packs again.
- Region select is the viewport's box select (`SubObjectFns.pick_volume`); the gizmo moves, turns and scales
  the selected plants as one group.
- Not built: embedded storage, autosave of edits, sharing edits in a collaboration session.

### V4, painting and converting (2026-12-25, not yet compiled or run)

- Ground: `engine_backend::scene::pick::Surfaces`, kind-agnostic: the pick contracts of the shown objects
  (coarse hits do not count) and components' `ground_altitude`. The brush ignores objects with a volume.
- Tools (`stored/edit/paint.rs`): paint fills a jittered lattice fixed to the volume up to the mesh's brush
  rule density, so a held stroke does not stack; scatter drops plants at random once a click; replace
  turns the plants under the brush into the selected mesh's type; erase as above. A stroke is one undo
  step. A green ring shows the brush.
- Limits: a volume takes only the types its file already has (matched by mesh path), so a volume with no
  file cannot be painted. `align_to_normal` and slope are ignored, the ground is looked for along world
  Y, and the content under the brush is collected again for every sample (not measured on a large level).
- Convert: the panel's button turns the selected plant objects (all, with none selected) into one file and
  one volume per category, with the rules and sizes of `convert_level`, as one undo step. It runs on the
  UI thread and the files stay when it is undone.
