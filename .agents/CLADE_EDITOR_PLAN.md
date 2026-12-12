# Clade editor plan: edit placement, see what Clade does, change every Clade setting

Design only, nothing built. First written 2026-12-11; **revised the same day** after the user's review. The
editor must be a working tool from its first phase, built around three jobs, in this order of value:

1. **see what Clade is doing, live** (C1);
2. **change every Clade setting**, project-wide and per plant, with a live preview and explicit, undoable
   writes (C2);
3. **edit where the plant's parts go**: select, move, rotate, scale, add, delete and re-seed twig and leaf
   placements on the skeleton, with gizmos and undo, saved with the plant (C3).

The A/B gate panel and the species generator come after them (C4, C5).

**Read for it:**

- `.agents/CLADE_PLAN.md`: sections 1-10 and "As built" M0-M8;
- `.agents/CLADE_RESEARCH.md`;
- the Clade code in `plugins/vendor/meshes`: `plant/format`, `plant/build`, `component/src/clade_*.rs`,
  `owned_composed_host.rs`, `feature/impostor/src/settings.rs`;
- `plugins/vendor/foliage/feature/place/src/settings.rs`;
- `plugins/vendor/plant_species/gen`;
- `.agents/PLUGIN_SYSTEM.md`, `.agents/UI_CRATES.md`, `.agents/INSPECTOR.md`, `.agents/SPRITE_EDITOR.md`,
  `.agents/ANIMATION.md` (its previews), `.agents/RENDER_RUNTIMES.md`;
- `plugins/vendor/render_bps/src/preview.rs`;
- the UI primitives: `wgpui-component` dock and tab panel, theme defaults, and `pulsar_reflection::prims::style`.

No source file, build, editor or GPU was touched. The mockups were made outside the repository; no images went
into the repo.

Every decision the user has to approve is in section 10, one per item. Each is marked unchanged, changed or new
by this revision.

## 1. What the tool is for

Today a Clade is checked by reading numbers in this repository's docs, by running `plant_fidelity.rs` studies with
environment variables, by running the bench's A/B suite, and by reading `VG_DEBUG` lines in `engine.log`. Every
step needs an agent. Nothing lets a person:

- move a twig;
- see which level a leaf draws at, or why;
- change a Clade setting and watch the plant respond.

The problems the agents found would each have been visible in a minute with the right panel open:

- coarse bark "shards" (the budget valve at 4096);
- the missing trunk (the DX12 `first_instance` bug);
- leaves brighter than classic;
- birch losing 7-11% of its area;
- oak's lobed leaf going from 32 triangles to 1.

**Non-goals:**

- **Modelling a prototype's geometry.** The bark mesh, the leaf shapes and the pieces inside a twig stay as
  imported or generated. Editing pieces inside a prototype is D23.
- **Painting trees into a level.** That is the foliage plugin's tool. The editor links to it (section 6).
- **A second cook, renderer, metric or settings system.** The editor drives the ones that exist.

## 2. The files

| File | Written by | Where | In the editor |
|---|---|---|---|
| `<name>.plantsrc` (`MPSR` v1) | the bench USD tool, the species generator | beside the `.mesh` (the pair is what makes a mesh a Clade) | **opens**; the base the edits apply to; never rewritten by the editor unless the user bakes edits into it (D16) |
| `<name>.plantedit` (new, D16) | this editor | beside the `.plantsrc` | holds every edit: per-plant overrides and placement edits; edited through the `.plantsrc` tab |
| `<name>.clade` (`MPLT` v3) | the `meshes.clade` preparer | beside the source, else `.pulsar/cache/clade/` | read-only; double-click opens its source's tab |
| `<name>.cladevg` (`CLVG` v2) | the same preparer | beside the `.clade`, else the clade cache | read-only, reached from the Cook panel |
| `<name>.cladereport` (new) | the same preparer, with each cook | beside the `.clade` | read-only: the Cook panel's per-level verdicts (kept, refused and why) for a plant that is already current; size-capped, declared in the disk budget |
| `<species>.plantspecies` (new, D11) | the species editor | project | its own editor (C5) |
| the paired `.mesh` | the import | beside the source | read for the classic side and the section mapping; stale after placement edits (D18) |

**The edit file replaces the first revision's `.cladeopts`.** It is one sidecar for both overrides and placement
edits, so a plant's edits travel together and are hashed into the cook key together.

## 3. Job 1: see what Clade is doing, live (phase C1)

### 3.1 The viewport

- **The preview** is an engine render runtime with a private SceneDB, as `render_bps/src/preview.rs` does it.
  - It works with no level open, never touches one, and is listed in the Tasks window's Renderers view.
  - `UpdateMode::WhenVisible`: a hidden tab costs nothing.
  - A ground plane, the project's sky and sun, and the plant at its median scale.
  - The single-plant draw path is D5.
- **Modes:** Clade, Classic, and Wipe.
  - Wipe is a second runtime with the same scene and camera, its surface clipped at a draggable line.
  - Difference x4 and the A/B metrics are C4.
- **Camera.**
  - It orbits the crown centre.
  - Pose buttons give the A/B suite's poses: up from eye height, level, down 45 degrees, top, under the crown.
  - The number keys give its 16 azimuths.
- **Distance bar.**
  - Percent of the hand-over (25% to 300%), with ticks at 25, 50 and 100% and the dissolve band drawn on it.
  - The hand-over is the engine's formula: `max(reach, 4) x cot(fov / 2) x view height / switch_pixels`.
  - Beside the bar: metres, the crown's height in pixels, and which representation draws (Clade, classic,
    impostor, far point).
- **Level bar.**
  - **Auto** is the shipped choice.
  - **Forced L0..L7** and **Thinning off** go through the preview's override word (D6).
- **"In level" mode** (D19) shows the same panels against the open level's viewport, filtered to this plant's
  type. This is how a plant is checked in context: among the forest, under the budget valve, with its real
  neighbours.

### 3.2 Debug views (the same menu in both modes)

| View | Source | State |
|---|---|---|
| Plant Pieces (115), Plant Piece Level (116), Plant Thinning Rank (117), Plant Enlargement (118), Composed Plants (119) | `vg_debug.wgsl` `dbg_plant` | exist |
| Cluster ID, LOD Level (100), Triangle Size (102), Raster Tier (103), Culling Survival (108), Error vs Tau (109), Material Bin (113) | VG debug views | exist |
| **Plant Overdraw** | composed fragments per pixel, heat 1..16+ | new view, id 120 (D7). SW Overdraw (104) counts only the software raster's tiles |
| **Coverage** (Clade vs classic) | green: both; red: classic only; blue: Clade only; from the wipe's two readbacks | new, CPU only, no shader |

In "In level" mode, a view can be limited to this plant's type (D19); other geometry draws grey.

### 3.3 The Clade frame report (the live numbers)

A per-frame counter block written by the composed passes. Each run's block is read back two frames late, through
the existing readback pattern. It is written only while a report is requested (an editor tab is open on it, or
the MCP asks), so it costs nothing otherwise. It replaces the `VG_DEBUG` environment variable's log lines (D20).

| Group | Counters | Already counted today |
|---|---|---|
| Plants | listed near, drawn composed, sent to the classic drawer (budget `clade_max_placements`, pipelines not ready, not resident), dissolving into the impostor, impostor, far point | classes exist in `stored_cull.wgsl`; not summed per type |
| Placements | composed, frustum-culled, occlusion-culled | `foliage.stored.vg_instances` (composed only) |
| Clusters | tested, emitted, dropped for want of room; per level: clusters and triangles (8 bins, from `KIND_LEVEL_SHIFT`) | emitted and dropped (`VG_DEBUG`) |
| Parts | drawn, thinned (collapsed by `vg_composed_place`), enlarged (by 1-2x, 2-4x) | none |
| Raster | hardware / software clusters and triangles; opaque / masked bin clusters | raster tier view only |
| State | budget scale, pixel error (`clade.pixel_error`), `switch_pixels`, shadow source (today a near plant casts through its impostor proxy, or the traced sun, not the classic mesh (`CLADE_PLAN.md`); the Clade shadow caster, plan M4 revised, changes that) | budget scale (`VG_DEBUG`) |
| Time | GPU ms of the Clade passes (`VgCull*Foliage`, `VgRaster*Foliage`, shade) and of the classic drawer, from the profiler's pass timings | exists |

**The Clade panel** (left, under the tree) shows the latest report as:

- a level histogram;
- the culled/thinned funnel;
- the raster split;
- a 120-frame strip of GPU ms and triangles.

Each figure is read a frame or two late and labelled so.

### 3.4 "Why is this piece at this level"

Click a pixel with the **Inspect** tool (or hover with Alt held):

1. A one-texel readback of the visibility buffer gives the instance, cluster and triangle.
2. Instance gives the placement. The cluster's part byte (`vgd_vertex_part`) gives the part row, and from it
   the piece and prototype.
3. The CPU twin recomputes the decision with the same functions the GPU uses (`helio_vg_format::composed`,
   `helio_clade_format::thinning`). There is no copy.

The readout:

```text
P0 (mesh 3)  placement 212  piece 412 (leaf)          drawn at L1 of 3   4 tris
cut          error 0.31 cm -> 0.42 px at 15.4 m   tau 0.50 px (pixel error 0.50 x budget 1.00)
             parent L2 error 0.88 cm -> 1.19 px > tau          -> L1 kept
             (forced levels and the plant's level bias, D21, shown when they apply)
thinning     size 2.6 px   min_part_px 2.0   density 1.00   rank 0x5be1...   survives (frame 18210)
enlargement  1.00          raster: hardware   bin: masked (alpha-cut, two-sided)
```

Selecting the row selects the placement in the tree and in the viewport, which is the way into job 3.

## 4. Job 2: change every Clade setting (phase C2)

### 4.1 Project settings

These are shown in the **Clade Settings** panel and edited live.

| Setting | Owner (group) | State | Live preview |
|---|---|---|---|
| `enabled`, `pixel_error`, `solid_error_scale` (no effect on the GPU today, plan M3), `min_part_px`, `max_boost`, `min_twig_px`, `max_twig_len_px`, `max_twig_widen`, `temporal` | meshes, `clade` | registered | yes, all |
| switch distance `switch_pixels`, `dissolve_band` | meshes, `impostors` | registered | yes |
| `clade_max_placements` (the near budget) | foliage, `foliage` | registered | yes, in "In level" mode (D22) |
| `level_fade_band`, `shadow_source`, `part_occlusion` | meshes, `clade` | **not built** (plan 3.9, M3-M4) | shown as "not built" with the phase that adds them; never a dead control |

**How a change applies:**

- A change is a **session override**. It goes to the preview runtime and, in "In level" mode, to the open
  level, through the level editor's existing session settings (the path `level_editor_set_session_setting`
  takes). Nothing is written.
- Each changed row shows the project value beside it and a reset.
- **Write to project** writes the overrides through the settings system as one undoable command. **Discard**
  drops them. Closing the tab with overrides asks which.
- This is D10, changed: the first revision kept overrides inside the preview only.

### 4.2 Per-plant overrides

These are stored in `<name>.plantedit`.

| Override | What it changes | Applied | Live preview |
|---|---|---|---|
| material role (solid, foliage) | classification, thinning kind | cook | after a recook (about 100 s for beech; see "Recook" below) |
| alpha cutoff, two-sided | the composed parts' surface values (today inherited from the mesh section) | host, per plant material | yes |
| section mapping | which `.mesh` section a plant material draws with (the heuristic picked wrongly on beech once) | host (`map_materials`) | yes |
| level bias | multiplies tau for this plant (0.25x..4x) | cut, through the plant word (D21) | yes, through the preview override |
| twig cap, part px, exponents | `PlantTuning` (cook-chosen from `TWIG_CAPS`, `PART_PX`) | plant word | yes, through the preview override |

Every override row shows the cook's own choice beside it, and its reset returns to that choice.

### 4.3 How edits flow

```text
edit            -> command on the editor's undo service (editor_context.services.undo)
                -> live: preview override word / session setting / host row; next frame
save (Ctrl+S)   -> <name>.plantedit via *.tmp + rename
                -> asset_preparation::prepare_asset(project, <name>.plantsrc) -> Ticket
Cook panel      <- the preparer's phases (reading, applying edits, cooking, composing, saving), log, cancel
hot reload      <- engine_fs events on .plantsrc / .plantedit / .mesh / .clade / .cladevg
                -> the composed holder reloads (current_composed); the tree and report refresh
```

- **The document.** `clade_editor::document::Document` holds the decoded source, the edit layer, the cook
  report and the undo history. It is testable without GPUI, as `sprite_format::document` is. It never holds
  the expanded plant: beech expands to 52 M triangles.
- **The cook key** gains the edit file's hash. `OPTIONS_HASH` is 0 today because no options exist.
- **Recook takes about 100 s, not an instant.** Since the per-plant tuning (cook revision 3, `plant_tuning`),
  beech_B's cook measures 98.5 to 107.7 s; the plant's acceptance and tuning dominate, the compose follows. So:
  - a recook is a progress task (the preparer's phases and its log in the Cook panel), cancellable;
  - the preview and the tree keep the last current plant, with a "stale" chip, until the new files land;
  - every edit that is live through an override (section 4.2's "yes" rows) never waits for a cook; only the
    cook-side rows (material role, and edits saved to `.plantedit`) do.
- **The preparation thread is one FIFO shared with impostor bakes.** A cook asked for by an editor tab can wait
  minutes; D15 proposes a priority lane. Until then the Cook panel shows the queue.
- **Hot reload from outside.** A rewrite of the source by the generator or the import reloads a clean tab, and
  re-binds the edit layer (section 5.4).

## 5. Job 3: edit placement (phase C3)

**"Where the trees go" has two meanings:**

- **Inside the plant:** where each twig or leaf cluster sits on the skeleton. This is the core of this job.
- **In the level:** where whole plants stand. That is the foliage plugin's placement; section 6 covers the link.

### 5.1 What can be edited

| Unit | Example (beech_B) | Operations |
|---|---|---|
| placement (a prototype placed in the plant) | 743: 248 of P0, 301 of P1, 193 of P2, the trunk once | select, move, rotate, scale, add, delete, re-seed, hide (preview only) |
| the skeleton placement (trunk, P3) | 1 | move, rotate and scale the whole plant's skeleton only; its pieces are not editable (D23) |
| pieces inside a prototype | 1,904 leaves in P0 | none in v1 (D23) |

### 5.2 Tools (viewport toolbar)

| Tool | Behaviour |
|---|---|
| **Select** (Q) | click: the pick of 3.4; drag: box select of placements whose centre projects inside; Ctrl adds, Alt removes; "select all of P0", "select similar" (same prototype within a radius) from the tree |
| **Move** (W), **Rotate** (E), **Scale** (R) | the engine's transform gizmos (`engine_backend` `helio_renderer::interaction`: gizmo draw and drag update, as the level editor uses them), in world or local space; snapping (0.5 cm, 5 degrees, 5%) |
| **Along branch** (B) | the selection slides along the bark tube it is attached to and turns about its axis. Each placement's attachment is the nearest tube piece of the skeleton (the cook's split: 339 tubes on beech; its `principal_axis` and tube radius), found once on selection. A drag keeps distance to the axis, and the twig's base stays on the bark |
| **Add** (A) | choose a prototype (tree or palette); click on bark: the placement is created on that tube, aligned to the tube's surface normal and the prototype's own base axis, with a random roll from a seeded stream |
| **Delete** (Del) | removes the selection (an edit, not a source change) |
| **Re-seed** (S) | a brush or the selected branches: removes the placements of the chosen prototypes in the region and scatters new ones along the tubes. Inputs: spacing (m), jitter, angle to the branch, roll range, scale range, prototype weights, seed. The scatter is deterministic (same inputs, same placements), and is stored expanded (D24) |
| **Inspect** (I) | the 3.4 readout |

**Gizmo drags are live.** The composed host already keeps each placement as a CPU row (`OwnedPlacement {
transform, prototype, rank_base }`, `owned_composed_host::lay_out`). A drag rewrites the selected rows'
transforms in the preview's table, with no cook. A prototype's `.vgeo` does not change when only placements
change.

**Undo:** one command per drag, add, delete or re-seed, on the editor's undo service.

**Selection display:**

- selected placements get the selection outline (the level editor's outline pass, `selection.background`);
- the gizmo sits at the selection's pivot;
- the Properties panel shows the transform as the reflected vector rows.

### 5.3 Where edits live, and what a re-import or regeneration does (format consequences)

**The edit layer** `<name>.plantedit` (D16). It is JSON, at most 16 MiB (refused above on read and write: a
fully re-seeded beech with every placement moved is about 0.2 MB), and written through `*.tmp` and a rename. It
is a user asset beside its source and is never deleted by a budget. It holds:

```text
version
base        source hash it was made against
overrides   materials (role, alpha, two-sided, section), level_bias, twig_cap, part_px, exponents
moved       [ { key, transform } ]
deleted     [ key ]
added       [ { id, prototype: content hash + name, transform, attach: { tube key, t, roll } } ]
reseeds     [ { region, prototypes, spacing, jitter, angle, roll, scale, seed } ]  (record; results are in added / deleted)
```

**Stable keys** (D17). A placement's key is FNV-1a 64 of:

- the prototype's content hash (its pieces' meshes and transforms), and
- its authored transform, quantized to 0.1 mm and 1e-4.

An added placement has a 64-bit id from a counter seeded by the plant. Keys do not depend on the placement's
index, so a source whose placements were re-ordered keeps every edit.

**The cook applies the layer.** The preparer reads source plus layer and produces the edited plant:

1. drop the deleted keys;
2. replace the moved keys' transforms;
3. append the added placements.

It then cooks as today. A placement-only change re-uses every prototype's cooked levels and `.vgeo` by content
id, so only the placement table is rewritten (time measured at C3).

**Thinning ranks must not follow indices.** Today a placement's rank base is its position in the expanded
(placement, piece) order. One added or deleted twig would then shift every later placement's rank and re-pattern
the thinning over the whole crown: a visible change far from the edit. With the change, the rank base comes from
the placement's key through `rank_of`, stored per placement as now. The CPU twin and the GPU read the same
stored word, so they still agree bit for bit. This needs a cook revision bump, recorded in `CLADE_PLAN.md` "As
built" when built (D17).

**Re-import or regeneration (the source changes under the layer):**

- Every edit whose key still exists applies.
- An edit whose key no longer exists is an **orphan**. The tab shows a banner and the tree an "Unbound edits (n)"
  node, with three actions per edit or for all:
  - rebind to the nearest base placement of the same prototype within 5 cm;
  - keep as an added placement;
  - drop.
- An added placement whose prototype hash no longer exists is an orphan too. Prototypes have no names in the format, so it rebinds to the
  prototype built from the same source mesh, or the user picks one.
- Nothing is dropped silently.
- A regeneration with another seed orphans every move and delete, which is expected. The generator's options
  can instead regenerate "keeping edits", which re-seeds only the untouched regions (C5).

**Baking.** "Bake edits into source" writes a new `.plantsrc` with the layer applied and empties the layer, after
a confirmation. It is for sources no tool will rewrite again (D16).

### 5.4 What placement edits make stale (D18)

The classic `.mesh` and its impostor atlas are made from the imported mesh, not from the `.plantsrc`. After a
placement edit:

- the near Clade shows the edited plant;
- the classic fallback (past the budget, before pipelines are ready) and the impostor past the hand-over show the
  original.

The dissolve would cross from one plant to another. The plant's bounds and its `stored_sphere` (hand-over and
culling) can also change when twigs move outward.

- **Recommended:** a plant with a Clade becomes the source of truth for its far representations.
  - The impostor bake reads the composed plant (source plus edits, L0) when one exists.
  - Bounds come from the edited plant.
  - The classic fallback draws the Clade at its coarsest levels instead of the `.mesh`.
  - A side benefit: the hand-over matches better, since near and far are then baked from the same geometry.
- **Until it is built:** the editor shows a warning chip, "Impostor and classic mesh show the unedited plant",
  and "Bake impostor from Clade" stays disabled with the reason.

## 6. Linking to the level ("where the trees go" in the level)

- **Used by:** the open level's foliage layers whose types use this mesh. Each row shows:
  - layer;
  - type;
  - instance count;
  - how many are near now.

  The query is answered by the foliage plugin through a kind-neutral extension point (D19); with foliage
  absent, the section says so.
- **Show in level:** frames the level editor's camera on the nearest instance and switches the Clade panels to
  "In level" mode for this type: report, debug views filtered to the type, the Inspect pick.
- **Painting, moving or deleting trees in the level** stays in the foliage tools. The editor's "Open foliage
  tools" opens them on that layer.

## 7. Layout (the v2 mockup)

The layout follows the engine's real chrome:

- the menu bar;
- the editor title row;
- the 44 px toolbar of 28 px icon buttons;
- 30 px panel headers;
- tab strips of plain tabs;
- the floating viewport toolbars;
- 26 px property rows with a 40% name column and `JetBrains Mono` values (`pulsar_reflection::prims::style`);
- the status rows.

| Dock area | Panels | Default size |
|---|---|---|
| Top | editor toolbar: save, undo/redo, recook; tool group (Select, Move, Rotate, Scale, Along branch, Add, Delete, Re-seed, Inspect); mode (Clade, Classic, Wipe; Preview / In level); write and discard overrides | 44 px |
| Left | **Plant** (tree: prototypes, placements, materials, paired mesh, unbound edits), **Clade** (the frame report), **Used by** | 320 px |
| Centre | **Viewport** with floating toolbars (debug view, pose, gizmo space, snapping), distance and level bars, the Inspect readout docked at the bottom | rest |
| Right | **Properties** (selection: placement transform, attachment, prototype, level; per-plant overrides), **Clade Settings** (the 4.1 table) | 380 px |
| Bottom | **Cook**, **Log**, later **A/B Gate** (C4) | 200 px |

## 8. Where it lives (plugin rules)

- **Crate.** `clade_editor` at `plugins/vendor/meshes/plant/editor` (D1): an editor-layer crate of the meshes
  plugin.
  - It depends on `helio-clade-format`, `helio-clade-build`, `meshes_component`, `engine_backend`
    (`render_runtimes`), `ui_helio_viewport`, `ui`, `ui_common` (the inspector), `plugin_editor_api`,
    `plugin_manager`, `asset_preparation` and `engine_fs` (gizmos come with the renderer's interaction module).
  - It registers nothing.
- **Root.** `meshes_plugin`'s `src/editor.rs`, behind its existing `editor` feature, registers:
  - the `PluginEditorProvider`;
  - the `.plantsrc` thumbnail;
  - the MCP tools `clade_report` and `clade_why` (`pulsar_mcp::McpToolRegistration`), so an agent reads the
    same numbers.

  A game links none of it.
- **Rendering changes, all inside the meshes plugin:**
  - the frame report counters (D20);
  - the override word in the composed header (D6);
  - the level bias in the plant word (D21);
  - the Plant Overdraw view (D7);
  - the type filter for debug views (D19);
  - the impostor bake from the composed plant (D18).

  Each phase that touches them loads the `helio-architecture` skill and ends with its report.
- **Foliage plugin:** the "used by" and near-count query and the type filter of its stored cull, through a
  kind-neutral extension point (D19). The meshes plugin does not depend on foliage crates.
- **Core and editor crates: nothing.** `architecture/kind-names.txt` does not grow, and `just arch` is unchanged.
- **Tasks:** loading, cooks, re-seed scatters, bake, impostor re-bake and C4's measurements each run as an
  editor task with its own log.
- **Disk:**
  - `.plantedit` is bounded (above).
  - The layout goes to `<appdata>/configs/clade_editor_layout.json` (the declared `configs` location).
  - Nothing new under `.pulsar/`; the gate is unchanged.

## 9. Phases and gates

Every phase runs:

- the standard gates: `just arch` unchanged, `cargo test -p one_owner`, `cargo test -p installed_plugins`
  (`installed_set`, `absent_plugins`);
- the touched crates' tests;
- clippy on the touched crates;
- naga for any WGSL;
- GPU tests on the software adapter only.

Real frames are the user's run. Each phase is usable on its own.

| Phase | What | Gate |
|---|---|---|
| **C1** See what Clade does | crate, provider, document (read), Plant tree, Properties (read-only), preview runtime (D5), poses, distance and level bars (forced level through D6), Wipe and Coverage, debug views (existing plus Plant Overdraw, D7), Clade frame report (D20) and its panel, Inspect readout, "In level" mode and Used by (D19), MCP `clade_report` / `clade_why` | unit tests: the document reproduces the plan's numbers (beech_B 743 placements, 177,294 stored, 52,455,966 drawn; hazel_B 345 / 320,912 / 3,644,515); the report's counters equal a CPU count on the software adapter for a fixed camera (placements, clusters per level, thinned parts); the Why readout equals `decide` and the cut test for 1,000 random picks; with no report requested and no override set, composed output is bit-identical to today's (`gpu_composed_masked`, stored-VG tests); the user's run: beech_B in the preview and in the bench level, the report's numbers beside the profiler's |
| **C2** Settings and overrides | Clade Settings panel (4.1) with session overrides, Write to project and Discard; per-plant overrides (4.2) in `.plantedit`; live preview of each; save, cook, hot reload; Cook panel and queue (D15) | unit tests: every registered `clade` and `impostors` key is listed (a new key without a row fails); a session override never writes a file; Write to project is one undo step; `.plantedit` round trip, size limit, its hash changes the cook key; an override's live preview equals the cooked result after save (same report counters) |
| **C3** Placement editing | tools of 5.2, gizmos, along-branch attachment, add, delete, re-seed, live rows, edit layer (D16), stable keys and key-based ranks (D17), orphans and rebind, bake into source; the stale-far warning, then the impostor bake from Clade (D18) | unit tests: apply(source, layer) is deterministic and undo restores bytes; re-ordered source keeps every edit; a regenerated source reports the orphans exactly; re-seed same inputs same placements; an added placement changes no other placement's rank (thinning of the rest unchanged, bit-identical); the user's run: move, add and re-seed twigs on beech_B, save, and see the same plant in the level |
| **C4** A/B gate | `helio_clade_build::ab` scoring moved from the bench (D8), Difference x4, Measure, Live (D9), flicker, pop, the CPU gate run | the moved scoring reproduces `clade_ab\q3`'s `verdict.json` from its frames; the gate table equals `study6_from_clade`'s rows |
| **C5** Species | `.plantspecies` and its editor (D11, D12); regenerate keeping edits | generator tests unchanged; a preset as a file generates the bytes `write_presets` does |

### As built: C0 (the viewer without a viewport, the first part of C1)

- **Crate:** `plugins/vendor/meshes/plant/editor` (`clade_editor`). It is registered from the meshes root,
  `src/editor.rs`, as a `PluginEditorProvider` behind `editor` (D1). It opens `.plantsrc` and `.clade`. Neither
  type is creatable. Cooking copies the file as it is. The tab opens on an editor task
  ("Open Clade: name") and does no work on the UI thread.
  - `document.rs`: `Document::open`, its freshness (current, stale or unknown, read from the header), the tree
    rows, Properties fields, stats and placements.
  - Placements come from the source, so an edit (C3) shows through `refresh`. Cooked prototypes are used only
    when the counts match.
  - `dock.rs`: a dock workspace with Plant and Materials on the left, Stats in the centre, Cook at the bottom
    and Properties on the right. The layout is saved to `configs/clade_editor_layout.json`.
  - `views.rs`: built only from `pulsar_reflection::prims::style` rows and `ui::alert::Alert`. It uses no custom
    colours, pills or badges.
- **Cook report:** `helio_clade_build::report` (`CookReport`, `PieceReport`, `LevelReport`, `Verdict`,
  `PieceKind`) and `cook_asset_reported`.
  - `cook_asset` is unchanged: it returns `cook_asset_reported(..).0`.
  - `shape_of` and `kind_of` read a piece's shape and kind back from a cooked `Clade`.
  - `det3` and `largest_scale` are now public, so the editor uses them instead of copies.
- **Tests (release, pulsar-1):**
  - **Byte identity:** `cook_asset` gives the bench's stored bytes for hazel_B and beech_B. The reported cook
    gives the same bytes as the plain cook. Each plant is cooked twice: hazel_B in 27.6 s, beech_B in
    237.6 s. hazel_B has 316 pieces, with 552 of 2,230 levels refused. beech_B has 383 pieces, with 592 of
    2,329 refused.
  - **Plan numbers:** beech_B 743 / 177,294 / 52,455,966 and hazel_B 345 / 320,912 / 3,644,515 are reproduced.
    All 17 bench plants open, beech_B in 0.05 s.
  - **Other suites:** `clade_editor` 5 + 2 ignored; `helio-clade-build --lib` 21; `one_owner` 2; `pulsar_plugins` 16
    + 3.
  - **Not run:** `just arch` (no python), clippy, and the meshes root test under `editor` (a different feature
    set would hash a second build).
- **What differs from the plan:**
  - beech_B.clade is now 9.10 MB and hazel_B.clade 16.59 MB.
  - Prototypes have no names in the format, so the tree names them by index and groups pieces by source mesh.
  - Mixed pieces do not survive the cook.
  - The cook report was not stored. Decided: a `<name>.cladereport` sidecar beside the `.clade`, size-capped
    and declared in the disk budget. The cook writes it; the `.clade` format is unchanged.
  - The preparer (`clade_prepare.rs`, owned by another agent) calls `cook_asset_reported` and writes the
    sidecar. It does not log the report's lines to the engine log.
  - Not built yet:
    - roots and bundles (they need the `.vgeo` decoded);
    - the thumbnail;
    - the viewport and everything else in C1.
  - The layout file is read on the UI thread at open. It is one small file.

### As built: C1-C3 without the viewport (checked by tests, not yet run in a window)

Built in `clade_editor`, all with `cargo test -p clade_editor` (18 pass):

- **Levels panel** (`distance.rs`): the GPU's level and thinning decision on the CPU, through `thinning::decide` (no
  copy of the rule), for the plant seen from 2 to 320 m; the totals equal the sum of every piece's own decision
  (tested); selecting a piece, level or placement explains why it is at its level (error against the pixel error, the
  parent level, the thinning test and rank, the enlargement). Cached per edit and per setting (it walks every piece).
- **A/B gate panel**: A is level 0 with nothing thinned, B the decision; per distance: share of triangles, pieces
  thinned, the worst error a drawn piece shows in pixels, pieces whose best level is still over the pixel error. It is a
  CPU read of the decision's numbers, not an image comparison (`render_regress` is the image gate).
- **Settings panel**: the seven decision settings as what-ifs with undo, redo and reset, and a switch for the plant's own
  cooked tuning. Not saved, and the engine's settings are untouched (the `clade` settings group is not registered).
- **Edit panel and layer** (`edit.rs`, `place.rs`, `editing.rs`): move, turn, size, re-seed, slide along the
  prototype's bark tubes, add a copy, delete, position boxes (Enter applies), undo and redo, save. Edits are keyed by
  prototype and place (1 mm grid), so a re-ordered source keeps them; an edit whose placement is gone is an orphan and is
  shown, never dropped. The layer is `<name>.plantedit`, JSON (D16: version, base source hash, overrides, material overrides, the
  edits as an ordered list), 16 MiB cap, rewritten in place; keys use the prototype's content hash and a 0.1 mm grid
  (D17). Undoing every edit gives the source back exactly, and re-ordering the prototypes keeps every edit (tested).
  **Deliberate deviation (confirmed):** the sketch in 5.3 has three sets (moved, deleted, added); the file keeps the
  edits in the order they were made so undo history and orphans survive a save and reload. The gizmo's picking and drag maths are tested; no
  viewport draws or feeds them yet.
- **Per-plant overrides** (`overrides.rs`, Settings panel, plan 4.2 and D21): level bias (a quarter octave per step,
  0.25x to 4x), twig cap, part size and the two exponents, each with the cook's own choice beside it, a step either way
  and a reset, undo and redo. They change the Levels and A/B panels at once and are saved in the `.plantedit`. The
  material overrides (role, alpha cutoff, two-sided, section) round trip through the file and are validated, but their
  row is disabled: the cook and the composed host apply them after a recook, which is not built. Not done: the layer's
  hash in the cook key (the preparer's file, a later window) and writing the cooked values into the `.clade`.
- **Species panel** (`species.rs`): every `.plantsrc` under the project's assets with its cook state (names and sizes
  only, bounded at 2,000 plants and 10 folders deep). Clicking a plant opens it in this tab (refused while there are
  unsaved edits, with a note): there is no seam for a plugin panel to open a file in a new tab, so it replaces the
  tab's plant.
- **Chrome**: Edit menu and toolbar undo/redo, Plant / In level switch (In level is disabled: needs the level
  editor's selection seam), counts in the tree header and panel titles, the freshness chip, the filter box.
- **Preview viewport** (`preview.rs`, feature `preview`, **not compiled yet**: the render crates are not
  dependencies of this crate until window 1). The private scene from level JSON (render_bps pattern), one
  `StoredFoliageComponent` with **virtual geometry off** over a one-file layer under `.pulsar/cache/clade_preview/`, orbit
  camera, gizmo picking and drag events wired to the editor's edit history (one undo step per drag).

- **Layout and chrome as the mockup**: plant tree over the Clade report on the left, the viewport over the cook,
  A/B gate and stats in the middle, properties and edit over settings on the right (View > Reset layout applies it over
  a saved one). The toolbar has Save plant, Recook, Clade/Classic/Wipe, Session overrides, Discard and Write to project;
  every one that cannot work yet is disabled with its reason as the tooltip.
- **Clade report panel**: the level histogram and the thinned funnel at the Levels panel's distance, a CPU estimate
  labelled as such (the GPU counters, plan 3.3, need window 3).
- **Eye toggles** on prototype rows hide a prototype in the preview (disabled with a reason in a build without it).
- **Gizmo drawing and picking** share one camera (`place::Camera`; a point projects where its ray came from, tested);
  the preview paints the three handles as dots. **Debug views** (`debug.rs`): the selector lists the plan's views; all
  but Shaded are disabled with what they need. Both are in `preview.rs`, not compiled yet.

Not built: the viewport running, the live Clade frame report (WGSL counters), debug views, the eye toggles, settings
that persist or per-plant overrides written to the file, the A/B image gate, opening a species from the list, the
In-level mode, and the Clade draw path itself (M9): the preview would show the placements through the engine's
stored-foliage path, not what the Clade does.

### As built: the v2 mockup pass (the last build)

The window was made to read as the v2 mockup, region by region. Code: `plant/editor/src/mockup.rs` (new), `dock.rs`,
`editor.rs`, `views.rs`, `panels.rs`, `editing.rs`, `preview.rs`. Layout file is now `clade_editor_layout_v3.json`
(an older saved layout is ignored, not migrated).

- **Docking.** Left: Plant | Materials | Species over Clade | Used by. Centre: the viewport. Right: Properties | Edit over
  Clade Settings | Impostors. Bottom: Cook | Log | A/B Gate | Levels | Stats.
- **Toolbar.** Menus, Undo/Redo, Recook, the `.clade` freshness pill, Clade | Classic | Wipe, Preview | In level (In level
  disabled: dropped), Frame report on/off (the renderer counts only while on and the Clade panel shows), the amber
  "Impostor and classic mesh show the unedited plant" warning (only with edits; it shrinks first, so nothing is cut off),
  Session overrides N, Discard, white primary Write to project, Save plant, Reload.
- **Wipe (split compare).** Two private renderers: the interactive Clade preview (B) and a passive classic one (A, the mesh
  with its impostors), the same scene file. A is clipped to the left of a draggable divider with a handle; the
  leader queues each camera into A's mailbox and forwards tab and dock visibility to A's runtime. Labels "A - Classic
  <mesh>" and "B - Clade level error X px". A second renderer exists only while Wipe is on. One renderer drawing both
  layers needs a per-layer scissor in the passes, which no pass has; that would halve the cost and is not built.
  Not verified on a GPU: two renderers at once, the clip, divider dragging.
- **Plant panel.** Header (plant name, placements badge, add/delete), the tree with moved/added badges from the edit
  layer, footer `<name>.plantedit` and the edit count.
- **Clade panel.** LEVELS DRAWN bars and the funnel rows in the mockup's order. Rows the GPU report does not carry
  (culled frustum/occlusion, clusters tested, dropped, raster HW/SW, bins, budget scale) show `--`; the GPU ms line
  shows `--` (the per-pass times are not bound here).
- **Why this level card.** Header `P<proto> - #<id> - piece <n> (<kind>)`, close button, rows Drawn, Cut, Parent, Thinning,
  Enlargement from the CPU decision (the same `decide` the GPU runs), Raster / bin `--` (the GPU's choice).
- **Viewport chrome.** Tool group (select, move, add, delete; rotate, scale, tube-pick disabled with their reason), snap
  step, debug view dropdown (unbuilt views disabled with their reason), distance stops, Level Auto 0..7, Thinning, and
  the status line.
- **Cook.** The task table (Prepare Clade, Compose, Impostor atlas, Queue). **Log:** problems, the job line, what is
  ahead. **Used by:** empty with the reason (needs the foliage plugin's kind-neutral query, D19). **Impostors:** the
  project's `impostors` settings, read-only. **Settings pages** have a search box; changed values show "proj X".

Left: a scissor-based single-renderer Wipe; the rotate/scale/tube-pick tools; the GPU pass times line; Used by; the Pose
control; and a look at the window on a screen (nothing here has been seen running).

### In-level mode: dropped

User decision: the Clade editor is the standalone editor of one plant (tree, placements within the plant,
materials, Clade levels and settings, preview, report, cook). It has no In level mode, no Used by section, no
Show in level and no placements-from-level path (no layer selection, edited-plant index, or level save and undo).
The eventual design is that the level editor's foliage tool set treats individual foliage instances as selectable
objects (they are only instances underneath); that lives in the foliage plugin, which owns it. Everything below that
mentions "In level", "Used by", "Show in level" or D19 is superseded by this note.

### The first window: what a first on-screen session must check

Run on a COPY of the project, on the GPU lock, with the memory guard on. Nothing below has been seen on screen yet.

1. **Opens**: the editor opens `beech_B.plantsrc` and `hazel_B.plantsrc` from the file browser; the tab title, freshness chip and status bar read right; no panic in `engine.log`.
2. **Layout**: the default layout matches the mockup (left: Plant / Materials / Species over the Clade report; centre: Preview / Levels; bottom: Cook / Gate / Stats; right: Properties / Edit over Settings); the left panel keeps its width after a restart; Reset layout works.
3. **Tree**: 743 placements of beech_B open, scroll and search without a hitch (time an expand and a collapse); the eye toggles hide a prototype in the preview; an edited placement shows its "edited" tag and loses it on undo.
4. **Preview**: the plant is drawn (virtual_geometry off, then the Clade toggle); orbit, wheel zoom and F (frame) work; the gizmo sits on the selected placement and one drag is one undo step; the Why-this-level card appears over the viewport for a selected piece and does not cover the debug strip; the debug chips switch the renderer's view (Plant pieces, level, rank, enlargement, Error vs tau); Plant overdraw is absent until the renderer has it; the Level and Thinning-off chips are disabled with their reason (D6 not built).
5. **Edit**: position boxes in Properties apply on Enter; the nudge keys (arrows, Page Up/Down), Delete, Ctrl+Z, Ctrl+Shift+Z / Ctrl+Y and Ctrl+S act only with the editor focused and never inside a text box; add, delete, re-seed, slide along the branch; Save writes `<name>.plantedit` beside the source (look at the file and at `.pulsar/cache/clade_preview/`: at most `a.foliage`, `b.foliage`, `preview.level.json`); a fresh editor reads it back.
6. **Settings and overrides**: each of the 7 settings and the level bias changes the Levels, Gate and Report numbers at once; undo and redo; Discard; "Session overrides N" counts right.
7. **Materials**: role, alpha cutoff and two-sided change, undo, save; `section` stays disabled with its reason.
8. **Levels / Gate / Report**: the bars and numbers agree with each other and with the CPU estimate; the report says which numbers are GPU counters and which the CPU estimate; with the shader window landed, the live counters appear and match.
9. **Cook**: the Cook job row shows none, then queued/running with its phase after a cook is requested, updates once a second only while a job is active (no repaint when idle), and shows a failure with the "not retried until the source or the layer changes" note; the Edit layer rows are right.
10. **Species**: every plant of the project is listed with its cook state; a click opens it in a tab (OpenAsset), or activates the open one.
11. **Empty and error states**: a plant with no source, no cooked file, a damaged `.plantedit` and an empty project each show a message, not a blank panel.
12. **Costs**: memory and VRAM before and after opening, the idle frame rate (the preview is WhenVisible: zero GPU when hidden), and no growth after 20 edits and undo/redo.
13. **MCP**: `clade_report` and `clade_why` answer for the open plant; `clade_why` equals the Levels panel's Why.

### Windows (shared files, in order)

1. **Window 1 (small)**: `clade_editor/Cargo.toml` (the `preview` feature and its six optional dependencies, default on),
   `Cargo.lock` (that crate's dependency list only: six lines, no package added), `engine_fs/.../locations.rs` (the
   `cache` entry's text names `clade_preview/`) and `.agents/DISK_USAGE.md`. After it: compile `preview.rs`.
2. **Window 2**: the preview compiled and run in the editor; fix what the first run shows.
3. **Window 3**: the Clade counters in the VG/M9 pass for the live frame report (4090 smoke first).

## 10. Decisions for the user (one at a time)

| # | Status | Decision | Recommended | Alternatives |
|---|---|---|---|---|
| **D1** | unchanged | where the editor lives | new crate `clade_editor` at `plugins/vendor/meshes/plant/editor`, registered from `meshes_plugin` behind `editor` | a module in `meshes_editor`; its own plugin (needs D12) |
| **D2** | changed | which files open | `.plantsrc` opens and is edited through its `.plantedit`; `.clade` and `.cladevg` read-only | hide the cooked files |
| **D3** | changed | where per-plant overrides live | folded into `.plantedit` (D16) | a separate `.cladeopts`; a `.plantsrc` v2 block |
| **D4** | unchanged | what "Classic" is | the paired `.mesh` when present, else the source at L0 unthinned | always the source at L0 |
| **D5** | unchanged | how the preview draws one plant | pull plan phase M9 forward (a mesh object with a Clade draws through the object path) as C1's prerequisite | interim: one stored foliage volume with one record |
| **D6** | changed | per-preview override word | one word in the composed header, written only by an editor runtime: forced level, thinning off, highlight and hide by placement set, the plant word override; zero cost when clear | override project settings while the tab is focused |
| **D7** | unchanged | Overdraw and Coverage | Coverage on the CPU from the wipe's readbacks; Plant Overdraw as VG debug view 120 | coverage as a shader view; no overdraw |
| **D8** | unchanged (now C4) | A/B scoring | move it into `helio_clade_build::ab`, shared by the bench | keep it in the bench |
| **D9** | unchanged (now C4) | live metrics | off by default; 2 Hz, 720 x 720, still camera | on by default |
| **D10** | changed | how settings are written | session overrides applied to the preview and the open level; Write to project as one undoable command; Discard | overrides in the preview only |
| **D11** | unchanged (now C5) | species parameters | `.plantspecies` and a species editor in `pulsar.plant_species` | a kind-neutral panel extension in `plugin_editor_api`; presets in code |
| **D12** | unchanged | `helio-clade-format` as a meshes api crate | yes, add it to `pulsar.meshes.api` | leave it |
| **D13** | **reversed** | geometry editing | placement editing is in v1 (C3); prototype geometry is not (D23) | none (the first revision) |
| **D14** | unchanged | layout persistence | one layout per user under `configs` | per project |
| **D15** | unchanged | cooks waiting behind atlas bakes | a priority lane for editor-requested jobs | show the queue only |
| **D16** | new | where edited placements live | edit layer `<name>.plantedit` over an untouched source; the cook applies it; "Bake into source" on request | write the `.plantsrc` directly: lost at the next import or generator run |
| **D17** | new | stable keys and ranks | keys from prototype content hash plus quantized transform; rank base from the key (cook revision bump), so an edit never re-patterns the rest of the crown | index-based ranks (every add or delete re-patterns the thinning) |
| **D18** | new | far representations after edits | the impostor bakes from the composed plant, bounds from the edited plant, classic fallback draws the Clade's coarsest levels; until built, a warning | keep baking from the `.mesh` and warn forever |
| **D19** | new | DROPPED (see "In-level mode: dropped"): "In level" mode and Used by | a kind-neutral extension point the foliage plugin answers (instances of a mesh in the open level, near count, a type filter for the stored cull and the debug views) | preview only, no level link |
| **D20** | new | live counters | the Clade frame report (counters written only when requested, read back two frames late), replacing the `VG_DEBUG` environment variable's logging | keep `VG_DEBUG` and parse the log |
| **D21** | new | per-plant level bias | 4 bits in the plant word (`.clade` v4), 0.25x..4x of tau, read by `vg_composed_kind` and the cut | no per-plant bias; project pixel error only |
| **D22** | new | showing another plugin's setting (`foliage.clade_max_placements`) | listed through the settings registry by its group and key when that group is registered; hidden when foliage is absent | link to Project Settings only |
| **D23** | new | editing pieces inside a prototype (leaves on a twig) | not in v1; a later "prototype mode" reusing the same tools | include it in C3 |
| **D24** | new | how a re-seed is stored | expanded (its adds and deletes), with its inputs recorded for re-running | parametric only (re-run at every cook) |

## 11. Risks

1. **D5** (single-plant draw path) gates C1's preview. Until it lands, only "In level" mode works.
2. **Edits diverge near and far** until D18 is built. The warning chip says so.
3. **The frame report must cost nothing when off.** Its gate is bit-identical output and no added dispatch with
   no request.
4. **Re-seed on scanned plants** places twigs the scan never had. Their prototypes still fit (they are the
   plant's own), but the crown's look is the author's responsibility. The A/B in C4 compares against the
   unedited plant only when asked.
5. **Session overrides in "In level" mode change the open level's look** until discarded. The toolbar shows a
   persistent "n overrides" state while any exist.
6. **Wipe doubles GPU work.** Both runtimes are `WhenVisible`, and the frame size is the panel's size.

## 12. Report (helio-architecture)

- **Design:** an editor-layer crate in the meshes plugin, registered from its root.
  - Preview through engine render runtimes.
  - Edits as a layer the one preparer applies.
  - Live numbers from a counter block the composed passes write on request.
  - Settings through the existing settings system and the level editor's session overrides.
  - Placement edits as live host rows.
  - No core, editor or Helio-core change.
- **AAA comparison:** production vegetation tools let an author place and re-seed twigs and leaves on a
  skeleton with gizmos and procedural scatter. They show LOD and overdraw views, per-level counts and a live
  comparison against the source. Ours draws the shipped near path in the editor, with the same counters the
  game produces, and explains each piece's level from the same functions the GPU runs. Its edits keep the
  thinning pattern stable, because ranks come from keys. The editor's cost scales with one plant (or one type,
  in level mode) and the panel's pixels, and is zero when hidden.
- **Deleted (when built):**
  - the `VG_DEBUG` environment variable logging (D20);
  - the bench's private scoring copy (D8, C4);
  - index-based rank bases (D17).
- **Verified:** nothing; this is a design.
  - Not verified: the placement-only cook time, the frame report's cost, and whether two runtimes fit beside an
    open level.
  - Mockup figures that are not quoted from `CLADE_PLAN.md` are illustrative.
