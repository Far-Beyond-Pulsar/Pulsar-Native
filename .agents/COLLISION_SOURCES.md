# Collision sources

The scene's colliders as every effect reads them: one kind-agnostic contract that physics produces and any plugin
consumes. The frame owns it (`helio_frame_api::collision`, `crates/renderer/helio/crates/helio-frame-api/src/collision.rs`
and its snippet `src/shaders/collision.wgsl`); no plugin owns a per-consumer collider row.

## What is built (2026-12-21)

| Piece | Where |
|---|---|
| Contract: buffer key `collision_sources` (`COLLISION_SOURCES`), `CollisionSourceRow`, `shape`, `axis`, `effects`, `PlacedCollider`, the placement and `table()` | `helio_frame_api::collision` |
| WGSL: the structs, kinds, effect bits, `collision_applies`, `collision_shape_sdf`, `placed_collider_sdf`, `placed_collider_velocity` (`//!use frame_collision`) | `helio-frame-api/src/shaders/collision.wgsl` |
| The placement (source row at its owner into a `PlacedCollider`) | `helio-frame-api/src/shaders/collision_place.wgsl` |
| Mask gate in the row join (`RowTable::gated_on_bits`) | `helio-scene-join` |
| Producer: `ColliderSourceRow` derived from `ColliderComponent` on every write; velocities written back from the simulation | `physics_plugin::components::collision_source`, `collider.rs` (`collect_velocities`, `write_back`) |
| Consumers: neural fog (its simulation's hard walls, GPU) and neural fluids (the solvers' colliders, gathered per volume on the GPU) | `plugins/vendor/neural_fog/feature/src/scene_rows.rs`, `plugins/vendor/neural_fluids/feature/src/scene_rows.rs`, `.../neural_fluids/feature/shaders/neural_fluids_colliders.wgsl` |
| Consumer: particles (each step's way of a particle against the shapes, on the GPU) | `plugins/vendor/particles/feature/src/scene_rows.rs`, `.../feature/shaders/particle_sim.wgsl` |

## The source row (20 words, 80 bytes)

| Words | Field | Meaning |
|---|---|---|
| 0 | `effects` | which effects may use it (bits below); 0 is inert. The consumers' gate word |
| 1 | `layers` | physics layer membership bits (bit `i`: layer `i`); 0 when the producer resolves none (physics writes 0: it resolves the project's `.physlayers` for the simulation, but no consumer filters by layer) |
| 2 | `kind` | 0 none, 1 box, 2 sphere, 3 capsule, 4 cylinder, 5 cone; anything else is inert to readers that predate it |
| 3 | `axis` | 0 X, 1 Y, 2 Z: what a capsule, cylinder or cone runs along |
| 4..7 | `center` | the shape's centre offset in the owner's space (`w` 0) |
| 8..11 | `dims` | box: half extents; sphere: radius in `x`; capsule/cylinder/cone: radius `x`, full length `y` |
| 12..15 | `linear_velocity` | velocity of the shape's centre, m/s, world axes; zero for a collider no body moves |
| 16..19 | `angular_velocity` | rad/s, world axes |

The placed row (`PlacedCollider`, 32 words) holds the frame-to-local affine (3 rows), the centre in the frame, kind,
axis, effects, layers, dims and both velocities. The velocity at a point `p` is `linear + angular × (p − centre)`.

A shape is placed where physics simulates it: at its owner's position and rotation, **not** its scale (Rapier never
sees scale). Hidden owners still collide (no visibility gate).

### Effect bits

`FLUIDS` (1: participating media and fluid simulations), `LIQUID_SURFACES` (2), `POINT_SIMULATIONS` (4), `SOUND` (8),
`NAVIGATION` (16); bits 5..=30 free; `ALL` (1 << 31) is every effect, including later ones. A consumer places a row
when it has its bit or `ALL`. The collider has a toggle for `FLUIDS` (**Affects Fluids**, saved before as
`fog_obstacle`, read by a serde alias; off by default) and for `POINT_SIMULATIONS` (**Affects Particles**, on by
default: sparks land on what the player stands on). The others are reserved for the effects named and get a toggle when
their consumer exists.

### Turned colliders

A row has a centre and an axis but no rotation of its own. `ColliderComponent::rotation` turns a shape about its centre
in the owner's space, and the producer folds that in (`collision_source.rs`, `source_shape`): spheres and shapes turned
by right angles stay exact, and any other turn becomes the box around the shape, along the owner's axes. A cone that
points backwards along an axis is also its box. So nothing passes through a turned collider, but it takes more room than
it has: a thin panel or a long pole at 45 degrees is a full block to fluids and particles. A rotation in the row (four
words, read by `collision_place.wgsl`) would make them exact; nothing needs it yet.

### What is not in the row

Edge softness and push strength: how a medium answers a wall is the medium's choice, so each consumer keeps its own
(the old per-consumer row carried two physics constants for them). Convex hull and triangle mesh colliders: no compact
form yet, so physics writes an inert row. A new shape kind (a hull's planes in a side buffer, an SDF brick) takes the
next value after `shape::LAST` with its data; readers that predate it ignore it.

## Adding a consumer

1. Depend on `helio-frame-api` (any plugin layer may).
2. Add `collision::table(label, YOUR_PLACED_KEY, collision::effects::YOUR_BIT, capacity)` to your plugin's own
   `RowJoin`. Declare your placed buffer as `BufferContract<collision::PlacedCollider>` and `consumes` it.
3. In WGSL, `//!use frame_collision` (pass `collision::SNIPPET` to `module_with`) and test points with
   `placed_collider_sdf` / `placed_collider_velocity`. Never copy the structs or the SDF (`one_owner` catches it).
4. Bind a one-row zero buffer when your table is absent: a zero row is unplaced (kind 0) and never inside.
5. If your effect has no bit, add one in `collision::effects` and `collision.wgsl` (the layout test checks both), and
   a toggle on the collider in the physics plugin.

## A consumer with its own space: neural fluids

A simulation tests its own grid's points, millions a step, so it does not walk the placed rows per point. Its table places
up to 1024 rows; one workgroup per simulated volume maps them into the volume's grid (shape, centre, axes and both
velocities), keeps those that reach the box in row order (up to 256) and writes the solver's own record; the solver then
marks which colliders reach each 8^3-cell tile and its kernels test only those. Nothing is read back. The gather runs on a
stepped frame when the placed rows' or the volume rows' version changed, and sizes the mask's indirect dispatch (none
when nothing reached the box). A consumer with the same need should follow that shape. Details, limits and measured cost:
the plugin's README, "Collision sources".

## Cost

- Producer: a row write per collider insert/edit/removal (SceneDB's derived-row path). Velocity: the collider
  behavior walks only Rapier's awake bodies each run and writes rows only for publishing colliders on them, plus one
  zero write when a body stops; static colliders and sleeping bodies cost nothing per frame. A component edit between
  two runs derives the row with zero velocity until the next run (at most one frame).
- Consumer: one join table, re-derived only when the source rows, the owners' transforms or generations change (one
  packed dispatch, one workgroup); a still frame costs a signature compare. A project without the producer has no
  source buffer and the table places nothing. No consumer: nothing is built.

## Systems found that touch colliders or physics per consumer (2026-12-21 audit)

- Neural fog, neural fluids: consumed `neural_fog_obstacle_sources` (fog's api); migrated to this contract.
- Water: legacy `PhysicsComponent` on the `WaterSim` channel derives `WaterHitboxSourceRow` (`water_hitbox_sources`,
  water's api) with no shape (the join bounds by the owner's meshes). It reads no collider data; it goes with the legacy
  component (`level_migrate`). Its successor is a water consumer of this contract under `LIQUID_SURFACES`.
- `physics2d`: its own 2D world, no coupling to 3D colliders.
- Particles: a consumer of this contract under `POINT_SIMULATIONS` (built after the audit). Each step first
  lists the colliders within a component's reach, and its particles test only those; an emitter that does not `Collide`
  pays nothing.
- Foliage, decals, audio, AI, character: no collider consumer today. Each would add a table under its bit.
