# Instance picking plan (design, nothing built)

**Question (from the user):** instead of hard-coded bounds types (meshes pick by mesh bounds, lights by their
billboard, billboards by themselves), a component should say its own bounds and hit shape. Foliage should
supply a hitbox from the bounds of all the plants it holds, and ideally every plant gets its own hitbox (or a piece
of one). Is the editor set up for millions or hundreds of millions of hitboxes, and can this be a clean API?

**Answer in one paragraph.** Half of it already exists: `ContentGeometryRegistration { local_bounds, hit, triangles }`
is exactly "the component says its own bounds and hit shape", and several kinds use it. What is missing is
the second half: a **hierarchical** contract, so that a component with many sub-objects (a foliage layer: millions
of plants) answers "which sub-objects does this ray hit" from its own spatial structure, hands back an opaque
**handle** for the few that were hit, and only those few are ever turned into editor objects. A plant must never
get a hitbox *object*: 100 M of them do not fit (section 4). The cell grid the layer already has is the hitbox
hierarchy.

Status: **P0 and P1 built (see "As built" at the end); P2 onwards in progress.** The text below is the design; "As built" says what differs. Items marked *(unverified)* were not checked
against running code. Numbers marked *(estimate)* are arithmetic from verified sizes, not measurements.

---

## A. The contract first (kind-neutral; foliage is the stress case)

This is a **generic** system. Core and editor know no kind (`architecture/layers.toml`: the kernel layer names no
object kind; `architecture/kind-names.txt` may only shrink). The contract is therefore stated for any component, and
foliage is only the first consumer that needs its optional part:

> A component (through its plugin's registration) supplies **its own pick shape**, and optionally **its own
> sub-objects**. The editor asks: *what is your coarse shape; given a ray, what are you hit by; what is that thing;
> how do I change it.* It never learns what the thing is.

One registration per kind, three levels, each optional above the first:

| Level | Supplies | Needed by |
|---|---|---|
| 1. **Shape** | the object's local pick shape: a box, sphere, capsule or "custom" (a ray test the kind computes) | every content kind: meshes (triangles, box fallback), sprites, light2d (box), physics volumes (box, sphere, capsule from the collider; *unverified whether any kind registers colliders today*), terrain and voxel chunks (custom ray) |
| 2. **Ray refinement** | a `hit` that refines the coarse shape (today's `hit`: a triangle test) | meshes, sprites |
| 3. **Sub-objects** (optional) | `pick_ray` -> handles, `pick_volume` -> handle set, `resolve`, `apply` (the commit side, section 3) | foliage layers (millions of plants), voxel chunks (a chunk is a sub-object of a terrain), instanced meshes, future plants. **This is the part foliage drives** |

Icons (lights, audio) are **not** part of this contract: see B.1a. The shape vocabulary (box, sphere, capsule, triangle ray) is **geometry**, which core may know; it is not
a kind. A new kind that needs a shape core does not have uses "custom" (a function in its own plugin) and core gains
nothing.

The rest of this document designs level 3 against foliage (the stress case: 100 M sub-objects), then shows how
today's special cases move onto levels 1 and 2 so that the concept has one owner.

---

## 1. What exists today (verified against the code)

### 1.1 The registrations

`crates/core/engine_backend/src/subsystems/render/helio_renderer/interaction/registrations.rs`:

| Registration | Fields | Who reads it |
|---|---|---|
| `ContentGeometryRegistration` (category `render.content_geometry`) | `local_bounds(world, object) -> Option<(Vec3, Vec3)>` (the object's local box of this kind), `hit(world, object, local_origin, local_direction) -> Option<Option<f32>>` (`None`: no content to test, `Some(None)`: miss, `Some(t)`: hit), `triangles(world, visit)` (every triangle, local space) | `picking.rs` (`object_bounds`, `content_hit_distance`), `placement_point`, `content_triangles` (`ui_level_editor/.../scene_edit/origin.rs:106`) |
| `ViewIconRegistration` (category `render.view_icon`) | `icon(world, object) -> Option<[f32; 2]>`: size in world units per unit of depth | `picking.rs` (`pick`, `box_pick`) via `view_icon` |
| `ViewIconImageRegistration` | the icon's PNG and row key | the icon draw pass, not picking |

The kind's plugin root submits them (`p.add(...)`); picking names no kind.

### 1.2 Which kinds register what

| Plugin | Registration | Bounds | Hit |
|---|---|---|---|
| meshes (`plugins/vendor/meshes/src/runtime.rs:72`) | `ContentGeometryRegistration "meshes"` | `mesh_local_bounds`: a box around each enabled `StaticMeshComponent`'s `bounds_local` **sphere** (centre and radius), unioned | `mesh_hit`: `mesh_spatial::raycast_mesh` on the mesh's source triangles (keyed by `source_key`; whether it is a BVH or a linear loop was *(unverified)*) |
| sprites (`sprites/src/runtime.rs:55`) | `ContentGeometryRegistration "sprites2d"` | `sprite2d_local_bounds` | `sprites_component::pick::sprite2d_hit` |
| light2d (`light2d/src/lib.rs:48,55`) | two, "light2d.lights" and "light2d.occluders" | their own bounds | `hit` is `None` (box only) |
| physics (`physics_plugin/src/runtime.rs:1126`) | "physics.test_floor" | `None` | `None`; supplies `triangles` only (the placement and origin code) |
| lights (`lights/src/runtime.rs:65`) | `ViewIconRegistration "lights.icons"` (not a content registration) | none | the icon quad |
| audio (`audio/src/runtime.rs:63`) | `ViewIconRegistration "audio.picking"` | none | the icon quad |
| foliage | **nothing** (neither registration) | none | none |

So today a stored foliage layer, a wind object and a terrain have no viewport pick shape; they are picked in the hierarchy.

### 1.3 What is hard-coded in `picking.rs`

`SceneInteraction::pick` and `box_pick` (`.../interaction/picking.rs`):

- It walks **every object with a `StableId`** per click: `world.query::<&StableId>()`, linear in the object count.
  Visibility gates (`Visibility.visible`; locked is a gizmo concern).
- **Icons are special-cased before content**: if `view_icon(world, entity)` returns a size, the object is picked by a
  camera-facing quad (`icon_hit`) and its content is never tested. A light with a mesh child is two objects, so this
  works; a single object with both an icon and content would not be hit by its content.
- Content: the **AABB broad phase** (`object_bounds`, the union of all registrations' local boxes, rotated and scaled to a
  world AABB), then `content_hit_distance` brings the ray into object-local space (inverse of rotation and scale;
  degenerate scale falls back to a fixed ray) and calls every `hit`. An object with a box but no `hit` is
  picked **by its box** (`has_geometry == false`).
- **Tie-break**: nearest distance, then the already-selected object, then the lowest `StableId` string.
- Camera-relative f32 coordinates (`view.relative(...)`), a f64 origin.
- **`box_pick`** selects an object only when its **whole** projected bounds (8 corners, or the 4 icon corners) are inside the
  rectangle; sorted by `StableId`.
- The result is a `StableId` string, resolved by `world.entity_for(&id)`; selection is the `Selected { order }` marker
  component on entities (`pulsar_scene_model/src/components.rs:39`), multi-selection by order,
  `selected_entity()` the highest order (`world_ext.rs:325`).
- The gizmo (`interaction.rs:250` `selection_targets`) and the undo record (`ViewportEdit::Moved` ->
  `record_gizmo_drag`, `ui_level_editor/src/ui/panel/lifecycle.rs:467`) are **entity and `Transform` shaped**
  (`finish_drag -> Vec<(Entity, Transform)>`).
- Other callers: the headset's `pick_along` (`renderer/headset.rs:87`), `pad_move.rs:180`, the click path in `renderer.rs:1755`
  (`try_start_drag` for the gizmo first, then `pick`, then `select_object_atomic`).

### 1.4 How much of the user's idea is already there

| The user's idea | State |
|---|---|
| A component says its own bounds | **Exists** (`local_bounds`, per kind, by registration). |
| A component says its own hit shape | **Exists** (`hit`), as an object-level ray test with a box fallback. |
| Lights and billboards are special | **Stays as is (user decision)**: lights and audio use `ViewIconRegistration` (an icon selects the thing it represents, not itself); sprites use `ContentGeometryRegistration`. See B.1a. |
| Foliage supplies a hitbox from its plants | **Missing**: no registration, so no pick. The data is there: `StoredFoliageComponent` holds `cells` (box per cell: coord, min_y, top_y, edge) and `instances` on the CPU (`Arc<[...]>`, used by `canopy.rs`). |
| Each plant gets its own hitbox | **Missing**, and not as objects (section 4). |
| Clean API for millions | **Missing**: the object-level contract has no notion of sub-objects, so a layer could only be one box (every click inside a forest picks the whole forest) or one triangle soup. |

---

## 2. What is genuinely missing

1. **Sub-object hits.** `hit` returns one distance for the whole object. A layer needs "the ray hits plants #a, #b",
   as an opaque handle each.
2. **Resolution of a handle**: its world transform, bounds, a label, so the gizmo, the inspector and the status line can show it.
3. **A selection that is not entities**, because a plant has no entity (and 100 M entities would not be survivable).
4. **A commit path** for moving, deleting or duplicating a handle, and its undo, that does not rewrite a multi-GB file per drag.
5. **Visibility of the edit** in the drawers (a moved plant draws at its new pose, a deleted one disappears) without
   re-uploading the layer.
6. **A shape supply**: the plant's hit shape comes from the *mesh* (or Clade), which the foliage layer does not own.

---

## 3. The API in theory

Everything here is kind-neutral and lives next to `ContentGeometryRegistration` (engine side, the same crate and
the same registry mechanism). Names are placeholders.

### 3.1 The registration (function pointers, no per-click allocation)

Like today's registrations, a plain table of function pointers (a trait object per object per click would allocate
for every object in the scene; `pick` already walks all of them):

```text
PickRegistration {                        // category "render.pick"; submitted with p.add(.. origin: p.origin() ..)
    origin, name,

    /// LEVEL 1. The object's pick shape of this kind, object-local; `None` when it has none.
    shape: fn(world, object) -> Option<PickShape>,

    /// LEVEL 2 (optional). Refines a ray that crossed the shape (today's `hit`). `None` field: the shape is the answer.
    hit: Option<fn(world, object, local_ray) -> Option<Option<f32>>>,

    /// Triangles for the placement and origin code (today's `triangles`). Optional.
    triangles: Option<fn(world, &mut dyn FnMut(Entity, [Vec3; 3]) -> bool)>,

    /// LEVEL 3 (optional). Sub-objects: handles, not objects.
    sub_objects: Option<&'static SubObjectFns>,
}

PickShape = Box(min, max) | Sphere(centre, r) | Capsule(a, b, r)
          | Custom                                // the kind's own `hit` decides; `shape` only gives the coarse box

SubObjectFns {                                    // all take (world, object, ..); the editor never sees what a handle is
    pick_ray:    fn(.., local_ray, max_distance, limit, &mut Vec<PickHit>),   // nearest first; walks the kind's own structure
    pick_volume: fn(.., &Frustum, Contain | Overlap, &mut HandleSet),         // box select: ranges, not a handle per plant
    resolve:     fn(.., InstanceHandle) -> Option<InstanceInfo>,               // transform, local bounds, label, flags
    apply:       fn(.., &InstanceEdit) -> Result<InstanceEdit /* inverse: the undo entry */, EditError>,
}

PickHit        { handle: InstanceHandle, distance: f32 }
InstanceHandle(u64)                               // opaque; the kind decides (a plant's index, a chunk's coordinate)
HandleSet                                         // sorted ranges of u64, optional bitset (5.1)
```

`picking.rs` then does one thing for every kind: **shape first** (the generic box, sphere and capsule tests, which is
geometry), **refine only when the ray crosses the shape**, and **sub-objects only for the object the ray is inside**.
A kind without level 2 or 3 behaves exactly as today. The icon branch is **not** touched (B.1a).

### 3.2 Hit-testing: the provider's own structure, not hitbox objects

An instance does **not** get a hitbox object. The provider answers the ray from the spatial structure it already
has, and materialises nothing:

- **Foliage layer (first provider).** Cells are the top level: 32-byte `StoredCell { coord, first, count, min_y, max_y, top_y, edge }`
  *(verified, `foliage/api/src/stored.rs:72`)*. The ray walks the cells it crosses (a coordinate to cell index table, built
  once per layer, about 8 bytes a cell), tests each cell's box (ground square, `min_y` to `top_y`), and
  inside a cell tests each plant's **derived shape**: the plant's position and scale from the packed record
  (`unpack`, now private; a public `placed_instance` is the three-line seam), the type's `radius` and `height`
  from the type table, as a capsule or box. Cells are sorted by kind inside (built that way: "sorted by type, then by
  position", `StoredFoliage::build`), so a cell can be skipped for a hidden kind and tested by kind range.
- **Per-type shape.** The type's own shape comes from whoever owns the mesh. See 3.3.
- The result is a handful of `PickHit`s. Only the picked handful (typically 1, a box select's selection is a `HandleSet`,
  never expanded) becomes anything editor-visible.

### 3.3 Meshes and Clade supply the shape

The layer does not know the plant's geometry; it knows a mesh path per type. A second, small contract, defined in the
meshes API and consumed by foliage (the direction foliage already uses for `ImpostorWants` and `OwnedGeometryWants`):

```text
TypeShapeSource {
    /// A type's shape at scale 1, in plant-local space (origin at the base):
    fn shape(&self, geometry_key) -> Option<TypeShape>;
}
TypeShape { bounds: box, hit: fn(local_ray) -> Option<f32>, /* coarse proxies, no full triangles */ }
```

For a plain mesh this is the mesh's own bounds and the existing `raycast_mesh`. For a Clade (a plant made of a
skeleton and instanced twigs and leaves, `.agents/CLADE_PLAN.md`) it is a **coarse envelope** (the trunk capsule and a crown ellipsoid or
the composed bounds): picking a tree must hit the tree, not one of 2.8 M leaf triangles. Whether the composed host
exposes usable bounds today is *(unverified)*; the foliage cull uses only `StoredType.radius` and `.height`, and those
are the fallback (they are already in every layer file).

A layer asks for shapes only for the kinds it finds in a candidate cell, and only once per kind (cached per type).

### 3.4 The commit side

Edits are expressed over **handle sets**, not entities:

```text
InstanceEdit::Transform { set: HandleSet, delta: Transform /* object-local, about a pivot */ }
InstanceEdit::Delete    { set }
InstanceEdit::Duplicate { set, offset }
InstanceEdit::Restore   { ... }      // the inverse of Delete / Duplicate (the provider returns it from apply)
```

`apply` returns the inverse edit, which is the undo entry. The editor needs no knowledge of what is inside.

---

## B. One owner: migrating today's paths, ownership, what stays out, order

### B.1 One owner of the concept ("what is this object's pick shape")

**User decision:** `PickRegistration` replaces **only** `ContentGeometryRegistration`. Icon selection stays separate
(B.1a): `ViewIconRegistration`, `ViewIconImageRegistration` and the icon branch in `picking.rs` are unchanged.

| Today | Becomes | Left behind |
|---|---|---|
| meshes: `ContentGeometryRegistration { local_bounds, hit, triangles }` | `PickRegistration { shape: Box (the union of the enabled meshes' sphere boxes), hit: mesh_hit, triangles }` | nothing (a rename with the same functions) |
| sprites: same, with `sprite2d_hit` | `shape: Box`, `hit: sprite2d_hit` | nothing |
| light2d lights and occluders: box only | `shape: Box`, no `hit` (box is the answer, as today) | nothing |
| physics test floor: triangles only | `triangles` only (no shape: not pickable, as today) | nothing |
| lights, audio: `ViewIconRegistration` (quad, bypasses content) | **unchanged** (B.1a) | nothing |
| `picking.rs` `object_bounds` (union of local boxes) and `content_hit_distance` | generic code over `PickShape` (box, sphere, capsule, custom) | the union and the local-space transform stay (geometry, kind-neutral) |
| gizmo handles (`try_start_drag`, `interaction/math.rs`, `gizmo_draw.rs`) | **unchanged**: the gizmo belongs to the editor, not to a kind, and takes priority over objects | n/a (it is already kind-neutral; it is not a pick shape of any component) |
| the headset and pad picks (`headset.rs`, `pad_move.rs`) | call the same `pick`; no change | n/a |
| foliage layers, voxel chunks, terrain, wind (no pick today) | register a `PickRegistration` (foliage with `sub_objects`) | n/a |

### B.1a The icon path stays separate

An icon selects the **thing it represents** (the light, the audio source), not itself. So icon picking is not a pick
shape of the object: `ViewIconRegistration` (size per unit of depth), `ViewIconImageRegistration` and the `view_icon`
and `icon_hit` branch in `picking.rs` stay exactly as they are. The icon test resolves to the represented object; the
content path (`PickRegistration`) resolves to the object it hit; **both feed the same selection** and the tie-break is
nearest-wins as today (the icon is tested first, as today). **No behaviour change**, including for an object with
both an icon and content. (Former open question 7, resolved by this decision.)

### B.2 What stays out of the generic layer

- **No kind or plant vocabulary in core or editor crates.** The contract and its code (in the kernel crate below) say
  "shape", "handle", "sub-object", "set", "edit". The names foliage, plant, tree, cell, Clade, mesh type, impostor and
  voxel appear only in plugins. `architecture/kind-names.txt` must not grow, and `just arch` stays unchanged.
- **Spatial structures stay in the kind.** The cell grid, any tree over plants and any per-type shape cache live in the
  foliage plugin. Core never indexes sub-objects.
- **What a handle means** (plant index, chunk coordinate) is the kind's business. Core stores a handle as 8 opaque bytes.
- **How an edit is drawn** (the overlay, the hidden bitset, a delta layer) is the kind's drawers. Core only calls `apply`
  and stores the returned inverse.
- **What is shown for a selected sub-object** (the highlight) is a renderer feature of the kind's drawers; core only
  holds the selection.
- **Only geometry is generic**: shape tests (box, sphere, capsule, triangle ray), the object-local transform,
  the tie-break, and the box-select projection.

### B.3 Who owns the trait and the registration

| Candidate | Verdict |
|---|---|
| `engine_backend`, `subsystems/render/helio_renderer/interaction/` (a new `pick.rs` beside `registrations.rs`) | **Owner.** It is a kernel crate (`crates/core`), it already owns `ContentGeometryRegistration` and `ViewIconRegistration` and the code that reads them, the render thread calls it (`handle_left_click`), and `ui_level_editor` already depends on `engine_backend` for the same registrations (`origin.rs` uses `content_triangles`). One crate keeps one owner. It is re-exported through `helio_renderer` as today. |
| `plugin_editor_api` | **No.** It is the editor-UI plugin API (panels, menus, tabs); picking runs on the render thread and must work in a headless or game process without any editor crate. |
| `ui_level_editor::extend` | **No for the contract, yes for two small editor-side things**: the instance selection's *display* (inspector row, status line) and the commit hook in `record_gizmo_drag`; these read the contract, they do not own it. `extend` is the editor's UI contribution point; a pick shape is not UI. |
| `pulsar_scene_model` | **Only the data the world holds**: the `Transient` marker component (a proxy that is never saved, never listed), and an `InstanceSelection` component on the object entity holding its `HandleSet` (opaque). Both kind-neutral. |

Registration, as every other contribution (`pulsar_plugins::registration!`, `Contribution` with category `render.pick`):

```rust
p.add(engine_backend::subsystems::render::helio_renderer::PickRegistration {
    origin: p.origin(),
    name: "foliage.pick",
    shape: foliage_component::layer_pick_shape,
    hit: None,
    triangles: None,
    sub_objects: Some(&foliage_component::LAYER_SUB_OBJECTS),
});
```

A registration whose plugin is disabled is skipped (`origin`), as now. The plugin catalog lists it by `name`.

### B.4 Migration order (every existing kind keeps picking identically)

The order never changes behaviour except where stated; each step has a **regression test per kind** that passes before
and after.

| Step | Change | Regression tests (a pick and a box-select of a fixed scene, expected id and distance, before = after) |
|---|---|---|
| M0 | Write the tests first, against today's code. | meshes: `meshes/tests/picking.rs` and `interaction/tests.rs` (exist: lines 485, 505, 530); lights: `lights/tests/icon_picking.rs` (exists); **new**: sprites (the hit and the box), audio icon, light2d (box only), physics test floor (no pick, `placement_point` still lands on it), a kind with a box and no `hit`, the icon paths (lights, audio) stay under their existing tests |
| M1 | Add `PickRegistration` and the generic tester in `engine_backend`. **An adapter** reads every existing `ContentGeometryRegistration` as a `PickRegistration`, so no plugin changes. | M0's tests unchanged; plus a test that the adapter and a native registration of the same kind give identical hits |
| M2 | Migrate kinds one at a time to a native `PickRegistration`: physics (triangles), light2d, sprites, meshes; delete each old registration site. | per-kind M0 test after each |
| M3 | (Removed: icons stay on `ViewIconRegistration`, B.1a.) | n/a |
| M4 | Delete `ContentGeometryRegistration` (the adapter's last consumer) once no plugin submits it. The one-owner test (`cargo test -p one_owner`) is where this is enforced: the shape concept has one registration. | `one_owner`, `installed_plugins`, `just arch` unchanged |
| M5 | Add the sub-object level (`SubObjectFns`) and the foliage layer provider (P0 and P2 below). New kinds only; nothing existing changes. | foliage tests; the others unchanged |

There is no behaviour change in the whole migration: every step is a pure refactor under tests.

---

## 4. Scale: hitbox objects versus the provider's own structure

Verified sizes: `StoredInstance` 16 bytes (a plant that hangs, is stretched or mirrored takes two), `StoredCell` 32 bytes. The bench layer "trees" has 4,007,012 plants in
10,645 cells (about 376 a cell, from `bench/results/*.json`); the grass layer has 147,532 plants in 88 cells.
Everything below that is not one of those is an **estimate** (derived, not measured).

| Approach | Memory at 1 k | at 4 M | at 100 M | Per-click cost (estimate) |
|---|---|---|---|---|
| **A. One hitbox entity per plant** (an `Entity`, a `Transform`, a box, a `StableId` string, hierarchy row; at least 100 bytes) | 100 KB | about 400 MB | **about 10 GB** and 100 M inserts at load | the object loop in `pick` is linear in objects: 100 M iterations a click, seconds. **Not viable** |
| **B. A BVH over every plant box** (32 bytes a node, about 2 nodes a plant) | 64 KB | about 256 MB | **about 6.4 GB** | about 1 to 3 µs for a ray, but build time (seconds to minutes at 100 M) and memory double the layer's own |
| **C. The layer's own cell grid, plant shapes derived on the fly** | 0 extra | **0 extra** (the 10,645 cells exist; the table is about 85 KB) | about 8.5 MB cells (266 k cells at the same density) plus the table; the 1.6 GB of instances is the layer's, not picking's | a ray crosses about 10 to 16 cells over a 1 to 2 km range at 128 m cells, 376 plants a cell, about 4 ns a test: **about 20 to 60 µs** at 4 M, the **same at 100 M** (it depends on density, not on layer size) |

Notes on the estimates:

- The ray length is capped by the view's far distance and the draw distance setting; at the density measured, a cell
  tests about 1.5 µs. A dense cell (grass at 100 k a cell) would cost about 400 µs: for that the cell is split by kind range
  (already sorted) and by a second-level split, or the grass layer is not pickable per plant (a layer-level pick only: a per-layer setting).
- C is the only option that is independent of the number of plants in the layer *except by density along the ray*.
- Memory for the CPU copy of the instances (16 bytes a plant: 64 MB at 4 M, 1.6 GB at 100 M) already exists for the
  GPU mirror; whether the CPU `Arc<[StoredInstance]>` stays resident at 100 M is the layer's problem, not
  this doc's *(the component keeps it today: unverified at 100 M)*.
- Selection and editing at these scales: section 5.

**Hypothesis to verify (UNVERIFIED, for the 100 M GPU id channel):** the virtual-geometry visibility buffer may already carry the instance id, which would make the GPU id channel cheap for that representation. Read so far: the hardware raster writes `vg_vis_pack(visible_cluster_index, triangle)` (`meshes/feature/vg-raster/shaders/vg_hw_raster.wgsl`, `vg/format/shaders/vg_format.wgsl:95`), and `vg_visible[ii]` is `VgVisibleCluster { instance, cluster_slot }`. So the id word names a visible cluster, and the instance is **one buffer read away** (`vg_visible[cluster].instance`), not in the word itself. Still to read: whether that VG instance row maps back to a stored plant index (stored layers expand per frame: `stored_vg.wgsl`, `vg_portal_instances.wgsl`), how the software, dense and ray-traced paths and `vg_resolve.wgsl` write the merged id, and the near and impostor drawers (which have no id output at all).

**Recommendation: C.** The hitbox of a plant is a function of (record, type shape), evaluated on demand. Only the
handful hit is turned into an `InstanceInfo`; a selection proxy exists only for what the gizmo needs (5.2).

---

## 5. Selection, proxies, commit, undo

### 5.1 The selection set scales as ranges, not entities

A selection of instances is `(layer entity, HandleSet)`. For stored foliage a handle is the plant's index in the file
(`u32`; the handle's `u64` leaves room for the layer). `HandleSet` is sorted `(start, len)` ranges, switching to a
bitset (12.5 MB at 100 M plants) when ranges fragment. Box-selecting a patch whose cells are wholly inside the
rectangle selects whole cell ranges without visiting plants; only partial cells test plants. A million plants
selected in clusters is about 10 k ranges (estimate). Entity-based selection (`Selected { order }`) is left for what is an
entity; instances are a **second selection set** held by the level editor next to it, keyed by layer entity. The
inspector, the hierarchy and the "selected objects" count read both.

### 5.2 Proxies: only for the primary and for the gizmo

The generic gizmo moves selected **entities**. To use it without changing core:

- one **selection proxy** entity per selected instance *set* (not per plant): a transient entity carrying
  `Transform` (the set's pivot), `Selected`, a `StableId` (`<layer id>#sel`), `Visibility` and a marker component
  `InstanceProxy { layer, set }` defined by the editor's extension (the editor knows the marker, not what is inside).
- A drag moves the proxy. The editor, when it records the move (`record_gizmo_drag`), sees the marker and turns the
  proxy's transform delta into `InstanceEdit::Transform { set, delta }` for the provider instead of a `Transform` undo entry.
- **Keeping proxies out of save, hierarchy and inspector:** they need a "transient, never saved, not listed"
  flag. No such marker is known to exist *(unverified: check the hierarchy and level save filters)*. The smallest core change
  is one kind-neutral component `Transient` that the level save, the hierarchy and the Scene Inspector's object
  list skip. Without it the proxy would be listed and saved.

A set of one plant is the common case (one proxy). A large set still has one proxy; per-plant proxies are never made.

### 5.3 Moves commit to an overlay over the base layer file

Rewriting the layer file (`StoredFoliage::build` then `encode`, and re-uploading a 64 MB to 1.6 GB pool) per drag
is not interactive. Instead:

- The base file stays **immutable for the session**. An edit is a record in a **delta**: `{ handle -> new record }`, `{ handle -> deleted }`,
  `{ new plants }`.
- The delta is drawn through machinery that already exists: **deleted and moved-away** plants set a bit in a per-layer `hidden`
  bitset (12.5 MB at 100 M) that the stored cull reads in `stored_decide` (one early `dropped`; WGSL in the shared
  window, the same place as the type filter and the switch scale), and **moved and new** plants are an ordinary small
  stored layer (a second `StoredFoliageComponent`-like row on the same entity) that draws through the same near and impostor
  paths. No new drawer.
- **Saving** is the point where the delta is merged into the base file (an atomic tmp and rename, a new layer pool). It renumbers
  handles, so the selection and the undo history are cleared (or the history is committed first) on a bake. A delta can also
  be kept beside the file (`<name>.foliage` and a small sidecar) so a session survives without a bake. *(Open question 1.)*
- **Undo** is a stack of `InstanceEdit` inverses (`apply` returns them). Memory is the size of the edits
  (a move of 1 M plants stores a delta transform and the set, not 1 M records). This stack sits in the level editor's
  history next to the entity-based entries.

### 5.4 Stable handles

The handle is the plant's index in the **base** file; it is stable while the base is unchanged. After a bake it changes. A file-order-independent
plant id (a 32-bit stored id in the record's free `variant` bits: not free; only 16 bits, and "nothing reads them yet")
would survive a bake, at a format cost. *(Open question 2.)*

---

## 6. Editor-side costs that are not picking

| Part | Cost at 4 M and 100 M | What to do |
|---|---|---|
| **Hierarchy** | Lists objects; plants are not objects, so no cost. The layer shows as one row. | Show a count row ("N plants, M types") and a "selected plants" row. |
| **Scene Inspector index** (`index::scan`) | Scans entities and archetypes; plants are not entities, so no cost; proxies are a handful. | None, once `Transient` exists. |
| **Property inspector** | Shows the proxy's transform, or "N plants selected" for a set (a mixed-value row). | A small set-edit row; the component's own properties unchanged. |
| **Gizmo draw and culling** | One gizmo at the pivot. Frustum and occlusion of the gizmo are the usual single object. | None. |
| **Selection highlight** | The highlight today is an outline pass for selected *objects* (the pass lives in `helio_renderer/pipelines.rs`; how it selects is *(unverified)*). Instances need either (a) a **selected bitset** read by the near and impostor drawers (12.5 MB at 100 M) or (b) the selected handful drawn a second time as tinted copies (cheap, fine up to a few thousand; wrong for a million). | (a) for large sets, (b) as the first step. |
| **Box select** | Cells wholly inside the rectangle are ranges; partial cells test plants. About the cost of the cull over the same cells (a few ms for the whole view, estimate). | Run it on a worker (editor task), show a progress state above about 100 k tested plants. |
| **Hover highlight** | One `pick_ray` per mouse move: the 20 to 60 µs of section 4, throttled to the frame. | Reuse the click path. |
| **Memory for the handle set** | Ranges or a 12.5 MB bitset at 100 M. | Per layer, released on deselect. |
| **Thumbnails, saved selections, "select all of this type"** | A type-filtered range over cells (cells are sorted by kind): cheap. | Provider method on a kind, later. |

---

## 7. Published approaches (by technique)

From a literature and documentation search by a research agent. **Confirmed** means a published source says it;
**inferred** means the research agent or this doc concluded it with no source; **estimate** means the research
agent's own arithmetic. Sources are listed at the end of the section.

### 7.1 Scale evidence: there is none at our scale

- No source publishes picking numbers at millions or hundreds of millions of instances. *(confirmed absence, within what was searched)*
- One source says a CPU acceleration structure is needed beyond about 10 thousand objects. *(confirmed, source S1; an
  engineering blog, not a benchmark)*
- A scene-description instancer is documented as "designed to scale to billions". *(confirmed as a design claim, S2; it is
  not a picking measurement)*
- Forum reports describe slowdowns at 10 to 70 thousand instances. *(anecdotes, not cited individually)*

Consequence: every per-click number in section 4 is our estimate and has no published check. The P2 and P6 gates
(measure on the 4 M bench layer, then a synthetic 100 M layer) are the evidence, not the literature.

### 7.2 Per-component bounds and ray test registered by the component

Exists elsewhere as a per-component registration (a request bus or virtual functions) with an opt-in flag for
components that want to be selectable by something other than their box (S3, S4). A picking-backend model lets many
backends each emit a list of (entity, hit) and merges them (S5). *(confirmed)*

**Compared with ours:** level 1 and 2 of section A are the same technique. **None of the sources has a "many items per
component" form**: their hit subject is always an entity. That is exactly our level 3, so level 3 has no published
precedent to copy and is the part to prototype first. *(confirmed for the sources read; the search was not exhaustive)*

### 7.3 Instance hits as (owner, index), selection as an index set on the owner

- A scene-description renderer's id-buffer pick returns a tuple (primitive, instance index, element, edge, point) into a
  small default target, with a chain of instancer contexts for nesting. An instance is never an entity. (S6) *(confirmed)*
- A foliage system keeps a transient set of selected instance indices per type and a locality hash that answers
  "instances overlapping this box". (S7) *(confirmed, from its published API reference excerpt; internals of its hit-proxy
  pass are unverified)*
- The pick mode chooses between the instancer, a single instance and the prototype. *(confirmed, S6)*
- Packed-instance viewport pages carry a per-transform id array and swap heavy scenes for bounding boxes. *(confirmed, S2)*
- A foliage cluster quad tree with fixed-capacity leaves exists; the leaf capacity is unknown. *(confirmed, capacity unverified)*

**Compared with ours:** matches section 3 and 5 (handle = (owner, index); selection is a set on the owner entity; no
entity per instance). Our `HandleSet` of ranges or a bitset is **inferred**, not published: no source stores selection
as ranges. A locality hash with an "overlapping box" query is our cell table and `pick_volume`; adopt the query shape.

### 7.4 GPU id buffer

- Click cost is independent of the instance count, **but only if every drawn form writes the id**: near geometry,
  impostor, composed part, billboard. *(confirmed, S1, and by reading ours: the drawers are separate, section 4 of the
  plan; how an id pass handles impostors and levels of detail is unverified)*
- One engine variant uses a 64-bit id plus depth with an atomic closest-surface lock, an asynchronous read back a few
  frames late, and click-through below 0.5 opacity. *(confirmed, S1)*
- A batched-render path's id is per draw command, not per instance, so a per-instance pick needs a second id channel.
  *(confirmed in a forum report; no primary source)*
- A synchronous read back stalls up to 25 ms in a forum report. *(anecdote)*
- **16-bit ids are a trap:** 4 M plants need 22 bits, 100 M need 27 bits. *(arithmetic, ours: 2^22 = 4.2 M, 2^27 = 134 M)*
- A 32-bit target at 1080p is about 8 MB. *(estimate)*

**Compared with ours:** this is the only technique whose click cost does not grow with N. The price is large for us: the
near drawer, the impostor drawer, the Clade and the billboard paths would each need an id output, and that is
**shared WGSL (windowed, with the 4090 smoke before it lands)**, plus 1 to 3 frames of latency, plus a layer's plants
must carry a stable id word the pass can write (record index; 22 to 27 bits fit a 32-bit target with room for a kind tag).
So it is the **100 M option**, not the first step.

### 7.5 Converting one instance to a full object on demand

A lightweight-instance "convert to object" exists in one engine, but its API is marked deprecated and forum reports
describe editor crashes. *(confirmed deprecated; crashes are reports)* A per-instance hit-proxy flag makes per-instance
picking opt-in there. **Compared with ours:** it is the same idea as our selection proxy (materialise the picked
handful), but as a persistent conversion it is precedent, not a design to copy. The explicit-user-action variant,
"realize the selected instances only", is a possible later command; our transient proxy never converts the data.

### 7.6 The ranking (the research agent's, with its numbers; all estimates)

| Rank | Approach | Cost at 4 M | Cost at 100 M | Notes |
|---|---|---|---|---|
| 1 | per-kind batch ray query `pick_instances(ray) -> [(index, t)]` over the existing cell field, then the existing triangles hook on the top few; selection = index set or bitset on the layer entity plus one transient proxy | about 1 to 10 ms a click | about 5 to 50 ms, only with a hierarchical cell skip and a cap | marquee is the weak point |
| 2 | GPU id buffer with a stable record-index channel, then a CPU refine of that one index | constant; one extra pass, 1 to 3 frames latency, about 8 MB target | the same | the only one whose click cost does not grow with N |
| 3 | brute-force batch ray over every plant | about 20 to 40 ms single thread | about 0.5 to 1 s | unusable at 100 M, especially for marquee |
| 4 | entity per instance | about 2.7 GB versus 256 MB (one quoted per-actor to instance ratio) | not viable | |

Storage arithmetic: 16 B x 4 M = 64 MB, x 100 M = 1.6 GB; a selection bitset is 0.5 MB at 4 M and 12.5 MB at 100 M.

**Reconciled with section 4:** rank 1 is the cell-grid walk of section 4 (option C), which this doc estimated at about
20 to 60 µs a click at the bench density. The research agent's 1 to 10 ms is **a factor of about 20 to 100 higher**. The
difference is mostly assumptions (its figure allows a general instance array, ours reuses a cell grid whose boxes already
exist and tests only cells along the ray). Neither is measured; **P0 and P2 measure it** and the gate numbers in section 8
decide. If the measured cost is nearer the research agent's range, it is still interactive at 4 M, and 100 M then needs
the hierarchical skip or the id channel.

### 7.7 Recommendation (after the comparison)

1. **At 4 M:** rank 1, as in sections 3 to 5: handle = (layer, index), selection = ranges or a bitset on the layer entity, one
   transient proxy for the gizmo.
2. **At 100 M:** keep rank 1's interface as the contract (`pick_ray`, `pick_volume`, `resolve`, `apply`), but back the click with the
   **GPU id channel** and CPU-refine only the one index it returns; marquee through cell-frustum tests that expand to
   instances only in cells the rectangle crosses, with a cap. Because the contract is the same, the backing can change
   without touching the editor. **Cost to state up front:** every representation (near geometry, impostor, Clade
   pieces, billboards) must write the id, which is shared WGSL in the windowed files.
3. **Commit and undo:** small edits write into the base buffer with undo records of (index, old 16 B, new 16 B), about 32 B each
   *(estimate)*; large edits store the operation and its inverse. This agrees with section 5.3's overlay for the
   interactive case; a direct write into the base pool is the alternative to the hidden bitset plus delta layer and is
   **cheaper when edits are few** (one record) but loses the "base immutable until bake" property. Choose in phase P5.
4. **Handle stability:** deletes and re-sorts shift indices, so a handle needs a generation (or a stable id) once edits
   exist. *(inferred, no source; this is section 5.4's open question 2, now with a stated reason.)*

### 7.8 Unverified and inferred, in one list

- *Inferred (no source):* selection as ranges or bitsets; a layered edit store over a base buffer; stable ids needing a generation.
- *Unverified:* the foliage hit-proxy pass internals; any measured pick time at 1 M or more instances; how an id pass
  handles impostor, billboard and level-of-detail forms; how the instancer format layers per-element edits; whether
  lightweight-instance conversion is current.

### 7.9 Sources

- S1: https://ruby0x1.github.io/machinery_blog_archive/post/borderland-part-2-picking (acceleration structure beyond about 10 K objects; the 64-bit id plus depth variant)
- S2: https://help.autodesk.com/cloudhelp/2024/ENU/Maya-USD/files/USD-for-Maya/USD-in-the-Maya-Interface/USD-objects-in-the-Viewport/GUID-532E99C9-F638-49E3-9483-800FDB9B65D7.html (instancer scale claim; packed-instance pages)
- S3: https://docs.o3de.org/docs/api/frameworks/aztoolsframework/class_az_tools_framework_1_1_editor_component_selection_requests (per-component bounds and ray registration with an opt-in flag)
- S4: https://2205--o3deorg.netlify.app/docs/user-guide/editor/handling-selection-viewport
- S5: https://docs.rs/bevy_picking/0.18.0/src/bevy_picking/backend.rs.html (picking backends that emit hit lists)
- S6: https://openusd.org/release/api/pick_task_8h_source.html (the id-buffer pick tuple and instancer context chain)
- S7: (vendor documentation page, link not kept) (a transient selected-index set per type; the locality hash query)

---

## 8. Phases and gates

Each phase ends with the `helio-architecture` skill's report where it touches rendering.

| Phase | Content | Gate |
|---|---|---|
| **P0: layer-level pick** | today's `ContentGeometryRegistration` for `StoredFoliageComponent` (foliage component crate, plain Rust; becomes a `PickRegistration` in B.4 M2 by rename, no rewrite): `local_bounds` = the union of the cells' boxes, `hit` = a ray over the cell boxes (the cell table), returning the nearest cell box hit; so the layer becomes clickable in the viewport. No new contract, no WGSL, no format change. | A layer is selected by a click on its plants; an empty ground click beside it is not; cost per click at the 4 M bench layer under 1 ms (measure, estimate 20 to 60 µs); unit tests on `StoredFoliage::build` fixtures; the click count in `pick` unchanged for scenes without layers. |
| **P1: the generic contract (B.4 M0 to M4)** | `PickRegistration` in `engine_backend`, the generic shape tester, the adapter, then each kind migrated, and `ContentGeometryRegistration` deleted (the icon branch and `ViewIconRegistration` stay). | The M0 regression tests for every kind pass before and after each step; `one_owner`, `installed_plugins`, `just arch` and `kind-names.txt` unchanged. |
| **P2: foliage provider, hover and select** | Cell-grid ray walk, per-plant derived shapes from `StoredType` radius and height, the public `placed_instance`; `InstanceHandle`; `resolve`; the second selection set; a status line and inspector row. No editing. | Click picks the plant under the ray at 4 M within 1 ms; box select of a 100 k patch under 50 ms; correct handle after reload. |
| **P3: shapes from meshes** | `TypeShapeSource` in the meshes API; meshes answer with mesh bounds; Clade with a coarse envelope. | Per-type shape cached; hits on a tree hit the tree, not a hole in the crown; the Clade case measured on beech. |
| **P4: proxy and `Transient`** | The `Transient` marker (core, kind-neutral), the selection proxy, the gizmo path, the commit hook in `record_gizmo_drag`. | A selected plant moves with the gizmo; save does not contain the proxy; the hierarchy does not list it. |
| **P5: overlay** | `hidden` bitset and delta layer in the stored cull (shared WGSL; window and a 4090 smoke first), `apply` and inverse, bake on save. | Move, delete, duplicate and undo of 1 and of 100 k plants without a layer re-upload; bake matches an equal rebuild byte for byte on a fixture. |
| **P6: selection highlight and scale** | Selected bitset in the drawers; the 100 M scale check. | Highlight of 100 k plants without frame cost above 0.2 ms (a budget to confirm); a 100 M synthetic layer picks in under 1 ms. |

**Build first: P0.** It gives users a click on a layer today, needs no contract, and its cell table is the start of P2.

---

## 9. Decided answers (main's judgement; the user may overrule)

Items marked "for user review" are the ones most likely to be overruled.

1. **Delta sidecar (for user review).** A delta sidecar beside the layer survives a restart; the bake happens on request or when packaging, not on every save. The sidecar needs a declared disk budget limit (`engine_fs::disk_budget`, `.agents/DISK_USAGE.md`) before it is written.
2. **No format bump (for user review).** The base is immutable between bakes, so the base index plus the base content hash is the stable id. Plants added in a session get ids in the delta; a bake clears the delta.
3. **Plants are selectable in virtual-geometry layers too.** Picking reads CPU data; only the highlight needs drawer work.
4. **Grass and ground cover:** a layer-level pick plus area or brush selection; a per-type "pickable as single instance" flag.
5. **Hidden per plant: yes** (it is how delete works, the hidden bitset). **Locked: layer-wide only.**
6. **`Transient`** is one kind-neutral core marker, honoured by save, hierarchy and inspector.
7. **Resolved (user decision):** icons stay separate from the pick contract (B.1a); there is no both-icon-and-content behaviour change.
8. **Rename (for user review):** `PickRegistration` replaces `ContentGeometryRegistration`, with the old name kept as an alias for one release (dynamic DLL plugins).
9. **Voxel:** the generic shape plus a custom ray now; sub-objects later.

## 10. Unverified (all of them)

- `mesh_spatial::raycast_mesh`: BVH or linear.
- Whether the composed host (Clade) exposes bounds usable as a pick envelope.
- Whether a "transient, never saved, not listed" marker already exists in the level save, hierarchy or Scene Inspector.
- How the selection outline pass chooses what to outline, and whether a per-instance bit can feed it.
- Whether the CPU copy of a stored layer's instances stays resident at 100 M.
- Every number marked *(estimate)*: ray length in cells, per-plant test time, memory of approaches A and B, the 20 to 60 µs, box-select times.
- The editor's behaviour with a million-range `HandleSet` in the inspector and status line.
- The VG visibility buffer as the GPU id channel: the id word is a visible-cluster index whose `instance` is one read away (read); whether that instance row maps to a stored plant index, and how the software, dense, ray-traced and merge (`vg_resolve.wgsl`) paths write it, is unread. The near and impostor drawers write no id.

## As built

### P0: layer-level pick (done)

- `foliage_component::stored_pick` (`plugins/vendor/foliage/component/src/stored_pick.rs`): `StoredPickGrid`, a coordinate to cell-index table plus the layer's box, built on the first pick (a `OnceLock` on the component, reset when a new file binds). `walk` visits the cells a ray crosses from near to far (a 2D grid walk clipped to the layer's box); `hit` returns the nearest cell box (ground square, `min_y` to `top_y`) the ray enters. `stored_pick_shape` / `stored_hit` are what the plugin root registers (`foliage.stored`).
- Measured (release, unit test on a synthetic layer of 10,609 cells and 3.99 M plants, 376 plants a cell): **0.03 us** a ray that hits at once, **1.23 us** a ray that walks all 103 cells across the layer, **0.30 ms** once to build the table. These are **cell-level only** and say nothing about per-plant cost, which P2 measures. They are far under the 20 to 60 us estimate of section 4 and the 1 to 10 ms research estimate of 7.6, because a cell test is a box test.
- Tests: six unit tests in `stored_pick.rs`; an end-to-end test `plugins/vendor/foliage/tests/layer_pick.rs` (a click on the plants picks the layer, a click beside, over or short of it picks nothing).

### P1: the generic contract (done)

- `engine_backend::subsystems::render::helio_renderer::{PickRegistration, PickShape}` in `interaction/pick.rs` (box, sphere, capsule, custom; sphere and capsule are tested by core, a box is the broad phase, custom is the kind''s `hit`). `picking.rs` reads one place (`local_bounds`, `local_hits`); `content_triangles` moved there.
- Migrated to `PickRegistration`: meshes, the foliage layer, the physics test floor, the lights test box, **sprites and light2d** (Plugin_Sprites#15 and Plugin_Light2D#6, the last two kinds on the old form). `ContentGeometryRegistration` is **deleted** (M4, #2305): the struct, its re-exports and the legacy loops in `local_bounds`, `local_hits` and `content_triangles` are gone. A dynamic DLL plugin built against the old registration must be rebuilt (the one-release alias of decided answer 8 has expired). Icons (`ViewIconRegistration`) are untouched (B.1a).
- The per-kind M0 picking tests of the last two kinds: sprites (`sprites/tests/picking.rs`: picked by its quad, a ray beside it misses, a hidden sprite and a disabled component are not picked) and light2d (`light2d/tests/picking.rs`: a light by its small box, an occluder by the box around its shape, a ray beside each misses, a hidden light is not picked).
- M0 tests (engine_backend `interaction/tests.rs`): a box with no ray test (native now; it was the legacy adapter''s `TestBox`), a box refined by a ray test, triangles only (not picked, triangles visited), an icon alone, an object with an icon and content (the icon wins, recorded), a native sphere; meshes (`meshes/tests/picking.rs`) and lights (`lights/tests/icon_picking.rs`) as before.

- A ray test gets a `PickRay`: the ray in the object's local space, and the same ray in the world in f64, as it was cast. A voxel planet (`voxel.terrain`, registered by the editor's part of the plugin) needs the second: at its ground its local space is half a metre coarse in f32. Its test is `Planet::long_ray` off the frame (`RayTest::Deferred`), so a click reaches a planet from any distance and never waits for forest nobody was near. Test: `plugins/vendor/voxel/tests/picking.rs`.

### P2: the layer's plants as sub-objects (done; no editing, no box select)

- Contract (`engine_backend`, `interaction/pick.rs`): `PickRegistration.sub_objects: Option<&'static SubObjectFns>` with `noun`, `pick_ray`, `resolve`, `count`; `PickHit`, `InstanceInfo`, `sub_object_summary`, `describe_sub_object`; `SceneInteraction::pick_sub_object(world, origin, direction, id)`. `pick_volume` and `apply` came with P4 and P5 below.
- Handles and selection (`pulsar_scene_model::sub_objects`): `InstanceHandle(u64)`, `HandleSet` (sorted disjoint ranges), `InstanceSelection { set }` on the object that holds the sub-objects, and the kind-neutral `Transient` marker. Re-exported through `engine_backend::scene`.
- Foliage provider (`foliage_component::stored_instances`): the cell walk of P0, then each plant of a crossed cell against a capsule derived from its record and its type's radius and height (the type table's envelope; since P3 the mesh's outline). A handle is the plant's index in the file, with the layer's position in the object in its top byte. `helio_foliage_api::placed_instance` is the public seam over the private `unpack`.
- Click path (`renderer.rs`): a click that picks an object also asks it for the sub-object under the ray and stores it as the object's `InstanceSelection`; selecting any object clears the previous one.
- Inspector row: the object header shows "N of M plants selected" (`ui_level_editor`, `object_header_section.rs`); it reads the world when it renders, so it follows the next repaint, not a scene revision (not checked in a running editor).
- Measured (release, unit test, 10,609 cells, 3.99 M plants, 376 a cell): **7.5 us** a click from above (tests the plants of one or two cells), **13.4 us** a long ray across the layer at plant height (stops after the first hit's cell). About 20 ns a plant; a ray that crosses all 103 cells inside the plants' height band and misses every plant would test about 39 k plants, about 0.8 ms (arithmetic from the 20 ns, not measured). The cell-level 0.03 us and 1.23 us of P0 are a different quantity. All inside the 20 to 60 us estimate of section 4 for the common click.
- Tests: engine_backend (33 interaction tests including the M0 set), foliage (`stored_pick`, `stored_instances`, `layer_pick`: a click selects plant 19 and describes it, a click between two plants selects none, the count is 32 plants), scene model (`HandleSet`).

### Coarse hits (#2306)

Written 2026-12-25; neither the code nor its tests are verified by a run yet. The same applies to the statement below that stored plants have `apply`.

A ray that meets only a layer's cell box, and no plant, is `RayTest::Coarse`: a click takes the layer only when no object has a surface under the ray, and placement never rests on it. Before, the box counted as a surface, so with the eye inside a cell every click took the layer and new objects were placed at the camera.

The click, Shift-click and box commits are `SceneInteraction::{select_picked, select_picked_sub_object, toggle_picked, box_select}`, so the checklist below runs headless (`plugins/vendor/foliage/tests/layer_pick.rs`, `interaction/tests.rs`). What is left for an editor: that it looks and feels right (steps 6 and 7).

### Hand-test checklist for the editor (P0 to P2; nothing here was run in an editor)

Open a level that has a stored foliage layer (a `StoredFoliageComponent` on an object; for example the bench trees layer; not the 3 km forest level).

1. **Click a tree or bush in the layer.** The layer's object becomes selected (hierarchy highlights it, the Properties panel shows it). Under the name, visible and locked toggles the header shows a line like **"1 of 4,007,012 plants selected"** (the numbers are the layer's own). The gizmo sits at the layer's object, not at the plant (a plant gizmo is P4).
2. **Click another plant** in the same layer: the line stays "1 of N plants selected" (a different plant; the selection is replaced, not added to).
3. **Click bare ground beside the layer, or the sky:** nothing is picked by the layer (no line). If another object is under the click, that object is selected as before.
4. **Click between two plants of a clump** (further than a plant's width from either): the layer's object may still be selected (its cells are hit) but the line should not appear.
5. **Click another object** (a mesh, a light icon): that object is selected and the plants line disappears from the header.
6. **Other kinds pick as before:** click a mesh (a click on its triangles selects it; a click in empty space inside its bounding box does not), a light or sound icon (its icon quad), a sprite in a 2D level, and box-select a few objects with the rectangle (an object is taken only when its whole projected bounds are inside). Their behaviour must not have changed.
7. **Cost:** a click in a large layer should feel instant (the measured cost is microseconds; any hitch on click is a finding to report).

8. **Box select plants:** click a plant, then Shift-drag a rectangle: the header count becomes the number of plants in the box (over 100,000 it says the limit was reached). A rectangle over no plant selects objects as before. Cost on release is a finding to report.

What is **not** expected yet: highlighting a selected plant. A click beside the trunk under the crown should select nothing (P3).

Known limits to report if seen: the header line updates on the next repaint after a click (it reads the world when it draws); a layer with several enabled layer components numbers its handles with the layer's position in the object.

### P3: shapes from meshes (done)

- Contract (`helio_mesh_api::MeshOutline`): a mesh as a stack of 8 height bands in its own space, each the box around exactly what the triangles do inside that band, plus the box around all of it. A ray is tested against the whole box, then the bands. It holds no geometry and does not grow with the mesh.
- Who makes it: the meshes' host (`meshes_component::impostor_owned`) loads the mesh of every `ImpostorWant` on a worker already; the outline is made there, with the load, and written into the want (`ImpostorWant::outline`). It stands for a mesh that gets no impostor too.
- Who reads it: `foliage_component::stored_instances` reads the wants the layer's entity already holds (`stored_host`), once a pick, one a type. No second registry, no load for picking. The plant's pose is the drawer's (`stored_model`: Rx * Ry * Rz, uniform scale), so a leaned or turned plant is picked where it is drawn; `resolve` gives the proxy the posed box.
- Until a mesh has loaded (or when it cannot), its plants keep the capsule from the type table's radius and height.
- Limits: a band is a box, so a click in a notch of the crown inside its band still hits; variants of one type share the type's mesh.

### P4: the selection proxy and the commit hook (wired; no shipping kind edits yet)

- `engine_backend` `interaction/proxy.rs`: the proxy is an entity at the first selected sub-object's world pose with `Transform`, `Visibility`, `Transient` and `InstanceProxy { layer, set }`, and **no `StableId` and no `Parent`**, so the hierarchy, the level save and the scene inspector cannot see it. It is never selected: while its object is the whole selection the gizmo (`selection_targets`) acts on the proxy, and the object stays selected everywhere else.
- `sync_instance_proxy` is the one owner of its lifetime (click, box select, undo, redo, restore). It makes a proxy **only for a kind whose `SubObjectFns.apply` is set**; for the others the gizmo stays on the object. Changing the object selection (viewport or hierarchy) drops the sub-object selection.
- A finished drag: `record_gizmo_drag` sees the proxy, `proxy_move` turns it into `InstanceEdit::Transform { set, from, to }` (the proxy's poses in the object's local space), `commit_instance_edit` applies it and returns the edit that undoes it (its `set` names the handles after the edit), and one `ExtensionUndo` step holds it. A shared session refuses the move (these edits are not replicated).
- **The stored foliage layer has `apply`** (`.agents/FOLIAGE_VOLUME_PLAN.md` V4: delete, restore and move go to the volume's edits, so a plant gets a proxy and a gizmo). Section 5.3 and the P5 overlay of this plan are superseded by it.
- Commands on "the selected object" mean the selected sub-objects while there are any: Delete (key, menus, radial and VR menus, hierarchy header button) asks the kind (`InstanceEdit::Delete`, undone by `Restore`) and, when it cannot, does nothing and shows a notification; Duplicate is refused the same way. A click on a hierarchy row drops the sub-object selection, and a command that names an object (MCP and AI tools, a row's own Delete) acts on the object.

### P5: box select (done; the overlay is superseded, see above)

- Contract: `SubObjectFns.pick_volume(world, object, &SelectionVolume, limit) -> VolumeHits { set, truncated }`. `SelectionVolume` is the screen rectangle as planes in the object's local space (`interaction/volume.rs`, `box_pick_sub_objects`).
- When sub-objects of the one selected object are already selected (a plant was clicked), a Shift-drag takes that object's sub-objects; a box that holds none selects objects as before.
- Bound: `MAX_BOX_SUB_OBJECTS` = 100,000, the nearest grid blocks first. The inspector's count line says when the box held more.
- Foliage: the cell grid is cut in four recursively and blocks outside are dropped; a cell wholly inside is one range without reading its plants, a cell across an edge is tested plant by plant. A plant is taken by its middle (base plus half its height), where an object is taken only when its whole bounds are inside.
- It runs on the render thread on release, like the object box select. Cost is not measured.
- Still not built: highlight of selected plants (P6).

### Hand-test checklist for the editor (P0 to P2; nothing here was run in an editor)

Open a level that has a stored foliage layer (a `StoredFoliageComponent` on an object; for example the bench trees layer; not the 3 km forest level).

1. **Click a tree or bush in the layer.** The layer's object becomes selected (hierarchy highlights it, the Properties panel shows it). Under the name, visible and locked toggles the header shows a line like **"1 of 4,007,012 plants selected"** (the numbers are the layer's own). The gizmo sits at the layer's object, not at the plant (a plant gizmo is P4).
2. **Click another plant** in the same layer: the line stays "1 of N plants selected" (a different plant; the selection is replaced, not added to).
3. **Click bare ground beside the layer, or the sky:** nothing is picked by the layer (no line). If another object is under the click, that object is selected as before.
4. **Click between two plants of a clump** (further than a plant's width from either): the layer's object may still be selected (its cells are hit) but the line should not appear.
5. **Click another object** (a mesh, a light icon): that object is selected and the plants line disappears from the header.
6. **Other kinds pick as before:** click a mesh (a click on its triangles selects it; a click in empty space inside its bounding box does not), a light or sound icon (its icon quad), a sprite in a 2D level, and box-select a few objects with the rectangle (an object is taken only when its whole projected bounds are inside). Their behaviour must not have changed.
7. **Cost:** a click in a large layer should feel instant (the measured cost is microseconds; any hitch on click is a finding to report).

8. **Box select plants:** click a plant, then Shift-drag a rectangle: the header count becomes the number of plants in the box (over 100,000 it says the limit was reached). A rectangle over no plant selects objects as before. Cost on release is a finding to report.

What is **not** expected yet: highlighting a selected plant. A click beside the trunk under the crown should select nothing (P3).

Known limits to report if seen: the header line updates on the next repaint after a click (it reads the world when it draws); a layer with several enabled layer components numbers its handles with the layer's position in the object.

### P3: shapes from meshes (done)

- Contract (`helio_mesh_api::MeshOutline`): a mesh as a stack of 8 height bands in its own space, each the box around exactly what the triangles do inside that band, plus the box around all of it. A ray is tested against the whole box, then the bands. It holds no geometry and does not grow with the mesh.
- Who makes it: the meshes' host (`meshes_component::impostor_owned`) loads the mesh of every `ImpostorWant` on a worker already; the outline is made there, with the load, and written into the want (`ImpostorWant::outline`). It stands for a mesh that gets no impostor too.
- Who reads it: `foliage_component::stored_instances` reads the wants the layer's entity already holds (`stored_host`), once a pick, one a type. No second registry, no load for picking. The plant's pose is the drawer's (`stored_model`: Rx * Ry * Rz, uniform scale), so a leaned or turned plant is picked where it is drawn; `resolve` gives the proxy the posed box.
- Until a mesh has loaded (or when it cannot), its plants keep the capsule from the type table's radius and height.
- Limits: a band is a box, so a click in a notch of the crown inside its band still hits; variants of one type share the type's mesh.

### P4: the selection proxy and the commit hook (built as plumbing, not wired into the click path)

- `engine_backend` `interaction/proxy.rs`: `spawn_instance_proxy(world, layer)` makes an entity at the first selected sub-object's pose (object-local to world through the object's transform) with `Transform`, `Visibility`, the kind-neutral `Transient` marker and `InstanceProxy { layer, set }`, and **no `StableId` and no `Parent`**: the hierarchy, the level save and the scene inspector list objects by `StableId`, so they cannot see it, which made `Transient` filters at those query sites unnecessary for now. `despawn_instance_proxies`. `InstanceEdit` (`Transform`, `Delete`), `EditError::Unsupported`, `commit_instance_edit` (calls `SubObjectFns.apply`; none registered: refused).
- Undo steps keep `sub_object_numbering(world, object)` (every kind's `SubObjectFns.numbering`, a token of what its handles are counted over) and are applied with `commit_numbered_edit`, which refuses one taken before a renumbering (`EditError::Renumbered`; the step is dropped with a notice). Foliage's token is each layer's file content key.
- `SubObjectFns.apply` was `None` for the foliage layer when this was built; V4 of the foliage volume plan set it, without an overlay (an edit re-uploads the layer's columns).
- Tests: a proxy stands at the selected sub-object, is absent from the `StableId` listing, carries `Transient`, is held by the gizmo (`selected` pivot at the proxy), despawns; no selection means no proxy; an edit with no kind that edits is refused.