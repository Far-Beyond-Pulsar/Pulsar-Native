# 2D plan: sprite levels, 2D passes as plugins, a 2D default pipeline

Status: analysis and plan, nothing built. Written 2026-12-09. Items marked **(unverified)** were
not read to the bottom; check them before building on them.

## 1. What exists today

| Piece | Where | State |
|---|---|---|
| `pulsar.sprites` plugin | `plugins/vendor/sprites` (root `sprites_plugin`) | Registered: `SpriteComponent` class, `helio.sprites2d` feature, scene rows (`sprite_instances`), texture binding, `sprites` settings group, hierarchy quick-add. |
| Sprite component | `sprites/component/src/component.rs` | 3D-overlay semantics: "1 unit = 1 pixel, origin at the view centre, every sprite draws over the 3D scene after post-processing". Props: `texture`, `tint`, `width`, `height`, `z_index`, atlas columns/rows/frame. Position comes from the owner's X/Y, roll, X/Y scale. |
| Overlay node | `sprites/feature/batch/src/feature.rs` | One `helio.pass.sprite_overlay` node (cull + batch, slot `Display`, 10) and `helio.pass.sprite_feedback` (slot `Feedback`, 50). Camera is fixed at `[0,0]` with half the frame as extent. |
| `helio-pass-sprite-simulate` | `sprites/feature/simulate` | Crate only. **No node** (RENDER_GRAPH.md says so: no frame contract for its velocity buffers). Used by examples. |
| `helio-pass-radiance-cascades-2d` | `light2d/feature/radiance-cascades-2d` (moved from sprites) | Its node `light2d_world` is registered by `pulsar.light2d` (section 8). |
| Standalone 2D demos | `sprites/examples` | Build a graph by hand (`SpriteBatchPass::set_camera`, `set_clear_color`). This is the only place a real 2D frame is made. |
| Sprite authoring | `plugins/vendor/sprite_editor` (`pulsar.sprite_editor`) | `.sprite` format, editor, `SpriteAnimatorComponent`. Writes `texture`/`atlas_*` of a sibling `SpriteComponent`. Not changed by this plan except where noted. |
| Default pipelines | `plugins/vendor/default_pipelines` | Ships `Deferred`, `DeferredFxaa`, `Forward` and lighting-model pipelines as `.rendergraph` files, all made from `helio_presets::Preset` (3D). No 2D preset. |
| Level editor | `crates/editor/ui_level_editor` (**a kernel crate, not a plugin**) | Opens `.level` (`ui_core/src/builtin_editors.rs:41,89`). Extension points in `extend/mod.rs`: tool modes, create entries, object icons, viewport overlays, plugin state, undo. `core/scene_edit/level_io.rs` saves and loads the one level format. |

Corrections to the premise:

1. Sprites *are* a plugin already, and its batch/cull passes sit behind a node. What is missing is the
   **2D frame**: nothing renders without a 3D scene under it, and nothing authors one.
2. The level editor is not a plugin today. "Plugin level_editor enters 2D mode" therefore means either
   (a) a 2D plugin registers a file type and an editor provider that wraps the level editor's shell, or
   (b) the level editor gains a "level kind" extension point. See decision D1.

## 2. Gaps

1. No 2D pipeline: a 2D level has no `.rendergraph` to run. Today a sprite draws only because the 3D
   deferred graph has the overlay node in `Display`.
2. `simulate` and radiance cascades have no node, so no pipeline can contain them.
3. `SpriteComponent` carries overlay-only fields and lacks 2D ones: sprite pivot/flip, 2D sort layer
   separate from z, material/shader choice, 9-slice, per-sprite light occluder/emitter flags, and a
   `.sprite` reference (animation) instead of a raw texture path.
4. No 2D level format, no 2D file type, no 2D editing mode (orthographic pan/zoom viewport, grid
   and snap, 2D gizmos, layer panel).
5. No tilemap anywhere in the repository (search found none); a sprite level without tiles is
   awkward. Treated as a later phase, not assumed.
6. No 2D physics or collision was found under `physics_plugin` **(unverified)**.
7. The level editor's viewport camera is 3D (fly camera, `ui_helio_viewport`) **(unverified how
   pluggable)**.

## 3. Target design

Rule from the repository: Helio and the kernel know no kind. All of this is plugin-side, with the
smallest possible new seams in the kernel.

### 3.1 Plugin split

Rule (from the owner): a plugin owns a render pass and the component whose data feeds that pass
through SceneDB GPU replication. A new plugin is made only for a new component-and-pass pair.
Plugins may depend on each other, but only when truly necessary.

| Plugin | Component(s) | Pass | Notes |
|---|---|---|---|
| `pulsar.sprites` (existing, extended) | `SpriteComponent` (overlay, kept), a new 2D sprite component with 2D-only props, `Camera2D` | cull + batch | Also owns the 2D editing tools (grid, snap, layers panel, sprite placement) and registers the 2D level kind with the editor. The level *format* is not here: it is the engine's (3.4). |
| 2D lighting (`pulsar.light2d`, id to confirm) | `Light2D` emitter, `Occluder2D` | radiance cascades | Occluders and emitters come from scene rows. |
| 2D physics (`pulsar.physics2d`, id to confirm) | several: rigid body, colliders, joints, simulation settings (it need not have a pass for each) | sprite simulate (the GPU bounce pass for masses of simple sprites) | Beside the 3D `pulsar.physics` (Rapier 3D); 2D would use `rapier2d` **(workspace dependency unverified)**. Writes sprite transforms through the owner transform, and the GPU simulate pass writes the sprites' pool, so it needs the sprites' row contract (`pulsar.sprites.rows`). |
| `pulsar.default_pipelines` | none | none | Gains the 2D file through a registration (3.3), not by naming the kind. |

### 3.2 Passes as nodes

Add nodes with the feature that owns each pass, like every other kind:

| Node | Pass | Placement | Contract needed |
|---|---|---|---|
| `helio.pass.sprite2d_world` | cull + batch with the 2D camera (pan, zoom, own clear) | opens a new `Phase::World2D`, or `Slot::Geometry` of the 2D frame | frame contract: 2D camera (centre, zoom, viewport) |
| `helio.pass.sprite_simulate` | `SpriteSimulatePass` | before cull | buffer contract for velocities (`pulsar.physics2d.velocities`); builds only when the scene has simulated sprites |
| `helio.pass.light2d_cascades` + `..._composite` | radiance cascades | after the world draw | contracts for occupancy and emitter grids, **derived from scene rows** (occluder and emitter flags on the sprite row), not host-owned. This is the work that removes the "no frame contract" blocker. |
| `helio.pass.sprite2d_feedback` | existing feedback pass | `Feedback` | none new |

Each node is added to `.agents/RENDER_GRAPH.md` and gets the standard `graph_node.rs` test (owner,
placement, `enabled` bypass, probed pins, disabled plugin means absent).

### 3.3 The 2D default pipeline

- Helio gets a **2D preset** (`Preset::Canvas2D`: frame setup, clear background, the 2D world
  draw slot, lighting slot, post/tonemap, present). It names slots and phases only, no kind.
  This is the one edit to Helio, and it follows the helio-architecture skill (zero central type
  knowledge).
- `default_pipelines` ships `Sprites2D.rendergraph` from it, with `replaces` empty (no old id).
- A 2D level stores that pipeline id, as a 3D level does today, so the loader, hot reload and the
  render graph editor need nothing new.

### 3.4 Format: `.level2d`

`.level2d` is its own file type with its own extension. It is registered in the crate that registers
`.level`: `LevelEditorBuiltinProvider` in `crates/editor/ui_core/src/builtin_editors.rs` (file types
`level` and `level.json`, editor id `level-editor`). A third `FileTypeDefinition` (`level2d`, its own
name, icon, default content and Levels category) is added there and listed in the same editor's
`supported_file_types`, so the one level editor opens it.

- The body is the 3D level's: `pulsar_scene::format::SceneFile` (objects, components, hierarchy,
  `world_settings`), loaded and saved by the same `level_io` and `runtime_level`. No schema change,
  no `kind` field: the extension chooses the level kind, so every existing level is untouched.
- A 2D level's header (`pipeline`, `pixels_per_unit`, background, grid) goes in `world_settings`
  (opaque to the runtime, round-tripped), and layers in a component or section (to decide in P1).
- Objects, components, hierarchy and undo are the 3D level's. Z of the transform is ignored by 2D
  components (D5).
- The level editor, given a path, looks up the level kind registered for that extension (3.5); the 2D
  plugin supplies its viewport, defaults and pipeline. The file type itself is named in the editor
  crate, so check the layer gate's `kind-names.txt` list for the new name (P0).

### 3.5 Editing mode

Recommended seam (D1 option b): a **level kind** registration in the level editor,
`ui_level_editor::extend::LevelKindRegistration { origin, id, extension, make_viewport, make_camera,
default_pipeline, default_objects, panels }`. The 3D level is the built-in kind. The 2D plugin
registers `level2d`, which:

- supplies an orthographic pan/zoom viewport camera and 2D input (middle-drag pan, wheel zoom,
  gizmo of two axes plus roll);
- adds grid and snap, a Layers panel (through `panel_kit`), 2D selection outline, sprite
  quick-add, drag a `.sprite` or image from the file manager to place;
- limits the Create menu and the hierarchy to what makes sense in 2D.

The shell stays kind-free: it asks the registry for the kind of the opened file. File type and
editor registration go through the existing `BuiltinEditorProvider` path (as `sprite_editor`'s
provider does), pointing at the level editor with the kind id.

## 4. Phases (each ends with its gate)

| Phase | Work | Gate |
|---|---|---|
| P0 | Audit the open items marked unverified: viewport camera seam, `level_io` header handling, 2D physics, how `RenderFeatureRegistration` picks a pipeline. Fix this document. | Doc updated, decisions D1-D5 answered. |
| P1 | The `.level2d` file type in `builtin_editors.rs` and its load/save through the existing `level_io` (round-trip and golden tests; `.level` behaviour unchanged). The 2D sprite component and `Camera2D` classes and rows in the sprites plugin. | `cargo test -p pulsar_scene -p sprites_component`; existing level tests unchanged. |
| P2 | Nodes: 2D world draw with camera, simulate and light nodes with scene-row contracts. Helio `Canvas2D` preset. `Sprites2D.rendergraph` shipped. | `graph_node` tests; `just render-regress` cases for a 2D scene (add to `regression/cases.toml`); no change to the 3D references. |
| P3 | Level kind extension point in `ui_level_editor`; `level2d` file type and provider; 2D viewport and camera. | Opens, edits, undoes, saves, reloads a `.level2d`; `just arch` clean. |
| P4 | 2D editing tools: grid/snap, layers panel, drag-and-drop placement, sprite animator hookup. | Hand check in the editor (the user runs it). |
| P5 | Runtime: load `.level2d` in a game and PIE; Build & Run; packaging snapshot. | A packaged 2D game runs. |
| P6 | Tilemap component and editor tool, 2D collision. | Separate plan once P1-P5 are accepted. |

Per the project convention, build every phase, log non-blocking issues in an Issues section here,
and resolve them in a cleanup pass.

## 5. Decisions to confirm (one at a time)

Decided 2026-12-09:

- **D1 Level editor seam: decided.** The existing level editor serves 2D and 3D. It gains a
  `LevelKindRegistration` extension point; 3D is the built-in kind, `level2d` is registered by the
  2D plugin. No second editor.
- **D2 Plugin split: decided.** One plugin per component-and-pass pair (3.1): `pulsar.sprites`
  (sprite components, cull/batch), a 2D lighting plugin (`Light2D`, `Occluder2D`, radiance cascades),
  a 2D physics plugin (several components: bodies, colliders, joints, settings; the GPU simulate pass
  is its one pass, and components without a pass are fine). Plugins may depend on each other only when
  necessary; the existing `pulsar.sprites.rows` contract is used, no new api crates. Plugin ids
  `pulsar.light2d` and `pulsar.physics2d` are placeholders.
- **D3 Level body: decided, share it, and the format is the engine's** (`pulsar_scene::SceneFile`, 3.4). A `.level2d` file has the 3D level's SceneDB object and
  component body and save/load code, plus a header (`kind`, pipeline, 2D settings) and layers.
- **D4 Names: partly superseded.** Extension `.level2d` stands. `pulsar.world2d` is no longer a
  plugin: the format is the engine's, the kind registration and tools are in `pulsar.sprites`.
- **D5 Transform: decided.** Keep the SceneDB transform and ignore Z; sort order is layer plus
  `z_index`.

## 6. Risks

- The overlay's contract (fixed camera, draws after post) is baked into `SpriteFeature`; a 2D camera
  must not change the overlay's behaviour in 3D levels. Add, do not alter.
- The light passes have never run inside a graph (only examples), so P2 carries the most
  unknowns: resource sizes, a texture the pass owns, resize behaviour.
- A pipeline that has no 3D scene must not trip the 3D feature gates (GI, shadows, sky). Verify the
  frame setup builds with no lights or meshes.
- Disk rule: any 2D cache (light fields, sheets) is declared in `engine_fs::disk_budget`.

## 7. As built (2026-12-09, written while building; verified items say how)

Built in this order. Nothing is committed or pushed. "Compiled" means `cargo check`/`test` ran in
the shared target directory; **no frame was rendered and no editor was opened** (the user runs
those).

### P0 audit, answered

| Question | Answer |
|---|---|
| Viewport camera seam | The level editor already has orthographic axis views (`ViewKind::Front`: looks along -Z, +X right, Y up, mouse pans) driven by `LevelEditorState.editor.camera_mode`. A 2D level opens in `CameraMode::Front`. No new camera. |
| How a pipeline is chosen | A level stores `world_settings.render_pipeline` (+ `pipeline_version`); `pipelines::pipeline_state` resolves the id. There is no engine default. |
| 2D-only frame | A frame is the nodes a preset places at slots and phases; a preset need not run the lit phases. New `Preset::Canvas2D` runs frame, prepare, canvas, display, output. **Unverified at runtime**: that the frame setup builds without G-buffer consumers. |
| `rapier2d` | Not a workspace dependency (`rapier3d 0.35` is). `cargo info` finds `rapier2d 0.36.1` on crates.io. |
| Kind-names gate | The gate's words are the plugins' kind words (`sprite`, `sprites`, `physics`, ...). Nothing in the kernel names `level2d` as a kind: the extension comes from a registration. **`just arch` was not run** (no python on PATH). |
| `level_io` header | `world_settings` is typed (`WorldSettingsData`) and round-tripped; 2D settings beyond the pipeline are not stored yet. |

### P1 and P2: what exists

- **Helio**: `GpuCameraUniforms::orthographic_xy_rect` (`helio-core/src/camera.rs`: the world
  rectangle an orthographic camera shows, from the inverse view-projection); `Slot::Canvas`
  (`helio-frame-api`: a 2D world drawn straight into the image; only presets that run it include
  it); `Preset::Canvas2D` (`helio-presets`; not in `Preset::ALL`).
- **`helio-pass-sprite-batch` / `-cull`**: `SpriteLayer` (`rows`, `world`, `clear`) and
  `with_layer`; the cull pass's `with_rows` and `follow_frame_view`. The overlay is unchanged.
  The row's padding became `pivot_offset` (a 2D placement reads it).
- **`pulsar.sprites`**: `Sprite2DComponent` (`sprites/component/src/sprite2d.rs`: pivot, flips,
  sorting layer + order, sheet), its own source buffer `sprite2d_sources` joined into
  `sprite2d_instances` by a second table with `rows_sprites2d.wgsl` (pivot offset turned and
  scaled with the owner); the `helio.pass.sprite2d_world` node at `Slot::Canvas`, which clears to a
  background and draws through the frame camera.
- **`pulsar.default_pipelines`**: ships `Sprites2D.rendergraph` and registers the new
  `pipelines::RolePipeline` for role `world2d`, which the sprites plugin asks for by name, so the
  sprites plugin names no pipeline path.
- Tests: `sprites_component` (row ABI, sort key, pivot/flip/frame), `default_pipelines_plugin`
  (the file validates, holds no lit node), `sprites_plugin --test graph_node` (the 2D node is in the
  2D pipeline and in no 3D one). `sprites_plugin --lib registers_under_its_class_name` fails here for
  an unrelated environment reason: the SceneDB implementation DLL was not built with the same
  package selection (see the "Release tests need impl DLLs" note).

### P3 and P4: what exists

- `ui_level_editor::extend::LevelKindRegistration` (extension, name, icon, colour, view,
  pipeline), `level_kinds`, `level_kind_for_path`, `is_level_file_name`, `level_file_extensions`.
- `ui_core` `LevelEditorBuiltinProvider` (where `.level` and `.level.json` are registered) adds a file
  type per registered kind, supports it in the same `level-editor`, and writes new files with the
  kind's pipeline. The open/save dialogs offer the kind's extension.
- Loading a level of a kind that names no pipeline gives it the kind's; the editor opens it in the
  kind's view.
- The sprites plugin registers `sprites.level2d` and a "2D World Sprite" create entry.

### Issues log (not blocking; to resolve in the cleanup pass)

| # | Issue | State |
|---|---|---|
| I-1 | No 2D editor grid, snap or layers panel. | fixed (Plugin_Sprites#11): the 2D grid follows the Toggle Grid switch (`helio_core::resource_keys::EditorGuides`, which the ground grid now follows too) and shows the location snap step; dragging snaps through the gizmo; `viewport/snap_typed_values` (off by default) rounds typed and stepped positions; a 2D level docks a Layers panel (`LevelKindRegistration::build_panels`): show/hide, lock, reorder, assign, each one undo step. Layers are the sprites' `sorting_layer` values, unnamed. Not run |
| I-2 | The 2D background colour is a constant (`WORLD_BACKGROUND`). A level-owned background needs a place in the level and a way to reach the pass, not a global. | fixed (Plugin_Sprites#12): `World2DComponent` (background, grid switch), created from World Settings in 2D levels only (`LevelKindRegistration::level_components`). Its derived row is packed by the sprite join into `world2d_rows`, which the grid shader reads to draw the background; without it the image is the same as before. Stored in the level file as a component, not in `world_settings`, so it saves, undoes and applies in games with no extra code. Not run |
| I-3 | No texture feedback node for the 2D world: textures for 2D sprites are not demand-streamed. | fixed (Plugin_Sprites#13): the 2D preset runs no `Slot::Feedback`, so `sprite2d_feedback` (the world) and `sprite2d_overlay_feedback` (the overlay over it) are canvas-slot nodes. Not run on a GPU |
| I-4 | The camera mode picker still offers the 3D views in a 2D level. | fixed (#2311): the kind names the camera modes its picker offers (`LevelKindRegistration::camera_modes`); the 2D kind offers the front view only |
| I-5 | Save As defaults to `untitled.level` in a 2D level. | fixed (#2311): `extend::save_as_default_name` defaults to the kind's extension (`untitled.level2d`) |
| I-6 | The 2D game camera is the existing orthographic `CameraComponent` (`orthographic_size` is half the visible height in world units). Not run. | unverified |
| I-7 | A 2D level has no starter objects (no camera). | fixed (#2311): the kind names the objects a new file starts with (`LevelKindRegistration::default_objects`); the 2D kind starts with an orthographic camera |
| I-8 | Radiance cascades lighting and 2D physics plugins: see section 8. | see 8 |

## 8. P6: physics and lighting

### Physics 2D (`pulsar.physics2d`, `plugins/vendor/physics2d`) — built, compiled, test not run

One root crate, no render pass (decision D2: a plugin owns components, a pass is optional).
- `RigidBody2DComponent` (dynamic/static/kinematic, gravity scale, damping, fixed rotation) and
  `Collider2DComponent` (box/circle/capsule/polygon/chain, friction, restitution, density, sensor, layer).
- `Joint2DComponent` (pin, weld, slider, spring, rope). Pins and sliders have an optional motor (speed and
  most force, followed during play; positive speed turns the object clockwise or slides it against the axis,
  as the limits are measured). `break_force`/`break_torque` (0: never) remove the joint until its component
  begins play again and publish `physics2d::Joint2DComponent.joint_broken`. The load is rebuilt from the
  solver's impulses of the last substep (Plugin_Physics2D#6).
- Colliders have an `offset` from their object, turned with it; like the shape sizes it is not scaled.
- A character rides platforms (kinematic bodies and bodies a joint holds): it walks relative to them and
  keeps their speed in the air. A loose body is ground like any other.
- Joint names are looked up in a map rebuilt only when a `Name` changes.
- Events `physics2d::Collider2DComponent.collision_enter`/`exit`, `trigger_enter`/`exit`; collision layers in
  Project Settings ("Physics 2D").
- Rapier 2D (`rapier2d 0.35`, added to the workspace beside `rapier3d 0.35`). One `Session` resource per play
  (`WorldActor::begin_play` adds an object from its sibling components, `end_play` removes it and
  drops the world with its last object), one system `pulsar.physics2d.step` after the component lifecycle step
  that steps and writes x, y and roll back to the object's `Transform`. Z is never touched (D5), so the
  sprites' rows follow without a link between the plugins. Steps are capped at 1/20 s.
- It runs on the frame thread, unlike the 3D simulation's own thread: a 2D level's body count is small. Move
  it when a measurement says so.
- Contract `pulsar.physics2d.classes`; registered in `plugins/installed/Cargo.toml` by hand in the
  generator's format (the generator test could not link in debug: LNK1189, see memory "Debug editor link limit").
- **Unverified**: `a_box_falls_onto_a_static_collider_in_the_plane` fails here before reaching physics
  (`scenedb_impl.dll` cannot be built with this package selection, same as the sprites lib tests). `cargo check`
  and the registration test pass.
- Not built: drag handles for colliders. Gravity is a World Settings field (issue I-9).

### 2D lighting (`pulsar.light2d`, `plugins/vendor/light2d`) — built, compiled, never rendered

- **Plugin**: `Light2DComponent` (colour, intensity, radius, source radius), `Occluder2DComponent` (box or circle, turn) and
  `Light2DEnvironmentComponent` (a level's ambient light and exposure). Each mirrors to a
  32-byte source row (`light2d_sources`, `occluder2d_sources`, `light2d_environment_sources`); a `RowJoin` with two WGSL placements puts them at the
  owner's X and Y (scale and roll applied; Z ignored, D5) as `light2d_emitters` and `occluder2d_shapes`. No other plugin is
  required: it meets the sprites only in the frame's Canvas slot order (sprites 0, lighting 50).
- **Pass**: `helio-pass-radiance-cascades-2d` moved from `sprites/feature` to `light2d/feature` (a plugin owns its component and
  its pass). `RadianceCascades2DPass::with_rows(SceneRows)` reads the scene rows instead of caller-owned buffers (rebinding when the
  mirror grows), `follow_frame_view()` follows the orthographic camera, and a new storage binding carries **occluder shapes** that the
  scene shader tests per texel (box and disc, up to 64) beside the old occupancy grid. The composite and the cascades are members
  only while an emitter row is live, so **a level with no light stays unlit**, not darkened. The old constructor path is unchanged
  (the dig demo and `gpu_light_leak` use it).
- **Node**: `helio.pass.light2d_world` ("Canvas: 2D Lighting", `Slot::Canvas` order 50): cascades then a multiply composite.
- Tests that pass: row ABI and zeroing (4), registration (2), the node is in `Preset::Canvas2D` and in no 3D preset, and the
  scene shader and the four others validate in naga. **Not run**: the placement shaders (they need the join prelude, so only a GPU
  run validates them), `gpu_light_leak` (this machine cannot load `profiling_impl.dll` for the test), `scene_inventory` (debug
  link limit LNK1189), so the ledger rows for the new classes and schemas are **not written**; the pass row moved to
  `light2d/ledger.toml`.
- **Per level**: the join packs the environment rows into `light2d_environment`; the composite takes the one in use with the
  highest priority, else the project's `light2d` settings. It also lights a level with no light.
- **Soft shadows**: a light with `source_radius` above 0 is an emissive, occluding disc in the cascades' scene, so shadows
  soften as it grows (and it brightens). At 0 a light reaches the world only through the occluders it falls on. An occluder re-emits the light it
  receives only on the side that receives it (`cs_light_surfaces`), so it never glows on the side it shadows.
- **Texture size**: a share of the view (setting `resolution`, default a quarter of each side, never above it), replaced on
  resize. Rgba16Float x 6, plus one surface-light texture per solved light layer.
- The join packs lights and occluders into 64 leading rows each (they were read by source row, which lost any past entity 63).
- Cost, by reading not measuring: one scene texture per frame (about ten compute dispatches plus the JFA steps); the light loop
  is 64 lights and 64 shapes per scene texel at most.

### Issues added
| # | Issue | State |
|---|---|---|
| I-9 | Physics 2D gravity is a constant; needs a World Settings field | fixed: World Settings, "Physics 2D", Gravity X and Y (`gravity2d_x`, `gravity2d_y`; default 0, -9.81). Not run |
| I-10 | No editor registrations for physics 2D (collider gizmo, create entries) | fixed: four Create menu entries and collider outlines in the viewport (no drag handles). Not run |
| I-11 | `just arch`, `installed_plugins` and `plugin_pass_lists` tests were not run (no python, debug link limit) | open |
| I-8 | 2D lighting: light layers and unlit sprites (see "Light layers and unlit sprites" below); a light with source radius 0 and no occluder lights nothing, so a light added in the editor starts at 0.25 | fixed (Plugin_Light2D#5), not run |
| I-12 | `pulsar.sprites` descriptor now lists `sprite2d_instances` in its buffer contract; `installed_plugins` contracts test not run | unverified |
| I-13 | The sprites, light2d and physics2d ledgers record their 2D classes and GPU source schemas | recorded (#2312) |

### Light layers and unlit sprites (Plugin_Light2D#5), as built

The composite multiplies the finished image, so what draws on the canvas tells the lighting what to leave alone
through `helio_frame_api::canvas` (Helio; it names no kind):

- **Sprites**: `Sprite2DComponent` `unlit` and `light_layer` (0 to 2; apart from the sorting layer) go into the
  row's class word (`SpriteRow::canvas_class`: 0 lit on layer 0, 1 unlit, 2 or 4 a layer). The join publishes
  `canvas_mask_users` and `canvas_layer{1,2}_users` while a sprite has one.
- **The lit mask** (`canvas_lit_mask`, Rgba8Unorm, output size): `helio.pass.sprite2d_lit_mask` draws the culled
  sprites again (`fs_lit_mask`). It is in the frame, and the texture allocated, only while `canvas_mask_users`
  holds a row. **Blended edges**: the mask is cleared to zero and blended source-over by the sprite's coverage
  as the colour is, so each channel (R unlit, G layer 1, B layer 2, the rest layer 0) is the share of the pixel's
  colour its class drew, and the composite lights each share with its class's light (the unlit share by 1).
- **Lights**: `Light2DComponent` `lights_layer_0/1/2` (default all), row word 7 holds the excluded bits.
  A layer gets its own solve only while sprites use it and some light leaves it or layer 0 dark
  (`light2d_layer{0,1,2}_excluders`); the jump flood and distance field are shared, so an extra layer costs one
  scene build and one set of cascade dispatches, and a scene and a result texture. With no mask and no excluded
  light it is the one solve and the plain multiply, as before.
- **Not built (out of scope)**: shadows that block only some layers. Every occluder, and every light's disc,
  shadows every layer. The 3D overlay (`SpriteComponent`) draws after lighting and is never lit.
- **New lights** added in the editor start with `source_radius` 0.25 (`NewComponentRegistration`); the class
  default stays 0, so existing levels are unchanged.
- **Not run**: none of this was compiled or rendered when written.

## 9. First render (Plugin_Light2D#4, Plugin_Sprites#10)

Read for what would stop a frame; written but not compiled or run when this was written.

- **The frame's origin.** The frame camera is relative to the frame's origin, which moves in 1024-unit cells with
  the eye, and the 2D passes frame the world by it. The sprite, light and occluder placements wrote absolute
  positions, so past the first cell the 2D world left the view. They now place with `placed_position` and are
  `from_owner` (placed again when the origin moves). What needs the absolute position adds the origin back: a
  sprite's parallax follow (`SpriteCamera.parallax.yz`), the cull's bounds for it (`CullUniforms.origin`) and the
  grid's lines and axes.
- **Routing.** The world layer's pass now says it writes the target (`writes_target`); without it the routing check
  logged that the 2D pipeline never writes its output.
- **Tests**: `plugins/installed/tests/render_2d.rs` (headless GPU, the whole editor path, at the origin and far
  from it: placement, sorting, flips, light, shadow, unlit); `helio-pass-sprite-batch` `shaders` and
  `scene_rows` tests for the 2D WGSL no test validated.
- **Open**: `Sprite2DComponent` is 64 by 64 units by default ("1 unit is 1 pixel at zoom 1"), while the front view
  and a `.level2d`'s played view start about 8 to 10 units high on each side, so a new sprite covers the screen.
  The sprite passes read `material_textures`, which only the materials plugin supplies, and that requirement is
  optional.
