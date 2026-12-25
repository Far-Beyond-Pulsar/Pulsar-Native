# Physics and SceneDB shared access

Audit and plan for making the physics plugin (`plugins/vendor/physics_plugin`, its own repository `Plugin_Physics`) use
SceneDB's multithreaded shared access (`crates/external/scenedb/docs/SHARED_ACCESS.md`: `SharedWorld`, `SharedView`,
`SharedSlot`, `write_many`, coalesced change cursors, `World::par_for_each`). Written 2026-12-17. Line numbers are of the
working tree on that day; the plugin's are of the files after phase 1 below.

Status: **phase 1 is built** (section 6). **Phase 2 is partly built since**: `Transform` is a shared cell now
(`pulsar_scene_model/src/components.rs`), so `world.shared_view()` can move an object while others read it, and plain readers use
`Transform::load`. The world is still behind `Arc<RwLock<SceneDb>>`, and the component phase still takes it for itself
(`write_in_turn`, `pulsar_game/src/tick/phases.rs`). Phases 3 and 4 are not built. Sections 1 to 5 are the audit of 2026-12-17:
what they say about `Transform` not being shareable no longer holds.

## 1. Current data flow

```
game thread, one tick                                         simulation thread "Pulsar-Physics" (one per session)
-------------------                                           -----------------------------------------------
TickLoop::run_component_phase                                 loop { wait inbox; apply Parts; run Rapier steps;
  scene_store.write()        <- the whole SceneDb, exclusive    push Output batches + events to outbox }
  tick_live_components(&mut store.world, ...)
    System "pulsar.physics.step" = runtime::run
      read_moves   Transform cursor -> who else moved what
      apply        outbox -> write_back -> world.get_mut      <- the write path this plan is about
      read_parts   component cursors -> Rows -> inbox -------->
```

* The step is one `System` (`registrations.rs:51`, `System::new("pulsar.physics.step", runtime::run).after(&[COMPONENTS])`)
  and runs inside `tick_live_components`, called with `&mut store.world` while the tick holds `self.scene_store.write()`
  (`pulsar_game/src/tick/phases.rs:91` takes it, `:116` calls `tick_live_components`). `scene_store` is
  `Arc<parking_lot::RwLock<SceneDb>>` (`engine_backend/src/scene/mod.rs:103`). So the physics step is not alone under
  the write lock: every component system, every native component callback and the script-facing component phase share
  that one acquisition. There is nothing to "batch the lock" for in physics: it takes no lock of its own; the tick does.
* The simulation never sees the `World` (`runtime.rs` header, `behavior.rs` header): Rapier state lives on its thread;
  what crosses is typed messages (`Part`) in, `Output` batches out. The game thread's whole SceneDB contact is
  `run`'s four calls above, so the audit surface is small.
* Results arrive a frame late through an outbox and are fenced against moves by others (`apply`, `Streams::fences`).

### 1.1 What physics writes to SceneDB each frame (the write path)

| Write | Where | Cost shape |
|---|---|---|
| `Transform` of each moving dynamic body's owner (position, rotation) | `behavior.rs` `WriteCtx::write_transform`: `world.get_mut::<Transform>(owner)` per body, then `self_writes.insert(owner, *transform)` (a `HashMap` write) | one `get_mut` guard per body, journal record + TransformRow GPU-mirror write on guard drop |
| `RigidBodyComponent.linear_velocity` / `angular_velocity` | `components/rigid_body.rs` `write_back`: a second `get_mut` per body, written whenever the value differs (every frame for a moving body) | second guard per body, second journal record |
| `CharacterControllerComponent.vertical_velocity`, `.grounded`; owner `Transform.position` | `components/character_controller.rs:431` `write_back` | same shape, per controller |
| Skeletal rig bones | `components/skeletal_rig.rs:551` `write_back` through `skeletal_pose_access().drive_bones` | other plugin's component, per rig |
| Events (`physics` namespace) | `physics_events::publish` | not SceneDB |

`get_mut` returns a `Mut` guard; each guard that was written through (`DerefMut`) fires, on drop, the GPU mirror write
(`Transform` derives `TransformRow`, `pulsar_scene_model/src/components.rs:86-116`), the change tracker, one change-journal
record and the object subscriptions (`scenedb_api/src/mut_guard.rs:175-185`, doc at `:120-140`). So **a moving body
costs two journal records per frame** (its `Transform` and its `RigidBodyComponent`).

### 1.2 What physics reads (the input path)

All through journals, none through a scan (`runtime.rs` `read_moves`, `read_parts`; `behavior.rs` `read_rows`):

* a cursor per behavior's component, one on `ComponentOwner`, one on `Transform` (`read_moves`, opened on the first
  frame). `Overflowed` means rescan everything (`rescan_all`).
* `read_moves` compares each journaled `Transform` with `self_writes` (what physics wrote last) to find moves made by
  someone else (editor, script, level load). `world.get::<Transform>` per journal entry.
* `read_rows` re-reads, per changed component instance, the owner link, the component (cloned) and the owner's
  `Transform` (`world.get::<ComponentOwner>`, `world.get::<C>`, `world.get::<Transform>`).

### 1.3 Two costs that come from the data flow itself (measured, section 7)

1. **Self-feedback.** The velocities physics writes into `RigidBodyComponent` are journaled like anyone's write. The next
   `read_parts` sees an entry for every moving body and, before phase 1, re-read the component, cloned it into a `Row`,
   sent it to the simulation, which compared it with its token and did nothing. Per moving body per frame, forever.
2. **Journal ring overflow forces a full rescan.** SceneDB's change journal keeps 65 536 entries (shared_access doc, "Journal
   overflow"). At two records per moving body that is ~32 000 moving bodies; beyond it every frame's read is `Overflowed`
   and `read_moves`/`read_parts` fall back to `rescan_all`, which sets `Row::moved` for every body and calls
   `set_position`, `set_linvel`, `set_angvel` on all of them (`rigid_body.rs` `apply`, the `row.moved` arm). Position and
   velocity equal what the simulation just produced, so the result looks right, but the work is O(all bodies) and
   `set_position(.., true)` wakes sleeping bodies. Measured at 100 000 bodies: `read_moves` costs 0.004 ms (it bails out
   on `Overflowed`) and `read_parts` 29 ms. Whether waking sleepers changes visible behaviour at that scale is **not
   verified**.

## 2. Who reads what physics writes

`Transform` is the most-read component in the engine; every reader below takes a plain `&Transform` or a copy through
`world.get`. Read from the tree on 2026-12-17.

| Reader | How | Evidence |
|---|---|---|
| Renderer, GPU mirror | derived `TransformRow` uploaded under the **read** lock: `store.world.flush_gpu_mirror(&queue)` | `engine_backend/.../helio_renderer/scene_renderer.rs:777-781` (`self.scene.read()`) |
| Renderer, scene read | `SceneRead::of(&store.world, ..)` per world revision under `scene.read()` | `scene_renderer.rs:532-538` |
| Renderer, coordinate spaces and sublevels | `sync` takes `scene.read()` for `frame_table` and each producer's `apply`; `scene.write()` only when something changed | `engine_backend/src/scene/helio_bridge.rs:615-640` |
| Renderer step | `scene.step()` on `&mut SceneDb` | `scene_renderer.rs:525-529` |
| Hierarchy, world transforms | `world.get::<Transform>` | `pulsar_scene_model/src/hierarchy_transform.rs:64`, `frames.rs` |
| Editor interaction (nudge, gizmo, picking) | `world.get::<Transform>` / `get_mut` | `engine_backend/.../interaction/nudge.rs:79,136,139`, `interaction.rs:442`, `renderer.rs:1930` |
| Scripts / Blueprint transform natives | typed component access through the world registry | `pulsar_world_registry/tests/transform_script.rs`, `pulsar_game/src/scripts.rs:259` |
| Journal consumers of `Transform` | `StaticMoveWatch` (`helio_component/src/static_move_watch.rs:36`, needs only "which entities changed"), meshes ray scene (`plugins/vendor/meshes/component/src/ray_scene.rs:322`, order/count needs **not checked**), splines (`splines/component/src/component.rs:535`, "anything changed"), `ui_editor` (`ui_editor/component/src/runtime.rs:359`, "anything changed"), the shared-editing watcher (`ui_level_editor/src/core/collab/watch.rs:93`, another owner's file, not read) | as listed |
| Other plugins that read it | `skm_editor`, `physics2d`, `voxel`, `character`, `meshes/host`, `meshes/feature/rays`: all `world.get::<Transform>` (45-odd files outside tests) | `grep "Transform>("` |

What that means for a shared write:

* **Every reader above is a plain `&T` read.** SceneDB makes that a *type* error while a shared writer may run: `SharedView`
  has no `get`, no query and no `Deref` to `World` (SHARED_ACCESS.md, "Compile-time enforcement"). The two exclusion
  mechanisms are: (a) `SharedWorld::exclusive()` / `shared()` gate (readers take `exclusive()` = `&mut World`), or (b)
  `World::shared_view(&mut self)`, which holds the `&mut World` for the view's life. Both mean *no plain reader runs
  concurrently with a shared writer*. They do not make a plain reader safe against one.
* Therefore a physics step that writes while other threads run **requires one of**: every reader of the written component
  becomes a shared read (`SharedView::read`, seqlock, never torn), or readers are excluded for the duration (the gate).
  The first is a migration of ~45 files; the second is what the lock already does, only per-row instead of per-world.
* The GPU mirror row is written inside the stripe (SHARED_ACCESS.md, hook table), so the renderer's upload sees mirror and
  row agree on the last writer. `flush_gpu_mirror` already runs under `scene.read()`, a lock mode that coexists with
  shared writers only if they go through `SharedWorld`'s gate, which `Arc<RwLock<SceneDb>>` does not.
* `RigidBodyComponent` is not `SharedPlain` (bools, enums and f32 interleaved: padding bytes; `SharedPlain` forbids padding,
  SHARED_ACCESS.md review fixes). Its velocities cannot be written shared as the struct stands (section 4).
* `Transform` could be `SharedPlain` (24 + 12 + 12 bytes, align 8, no padding, `Copy`), but the impl is `unsafe` and must
  live next to the type in `pulsar_scene_model` (orphan rule). **Added since** (see Status).

## 3. Why `par_for_each` is not the write path

`World::par_for_each` hands out `&mut T` to rows directly. `scenedb_api/src/query.rs` has no reference to the change
journal, the GPU mirror or object subscriptions (`grep` of `query.rs` for journal / mirror / hook finds nothing), unlike
`get_mut`'s guard. A pass over `&mut Transform` would therefore (a) not upload `TransformRow`, so bodies would not move on
screen, and (b) not journal, so `read_moves` and every other `Transform` cursor would miss the write. It is for components
no one mirrors or watches. It also does not give the entity id of the row, and it visits every row with that component,
not only the bodies that moved. Not used.

## 4. Target design

Goal: the physics step writes transforms (and velocities) without the scene-wide write lock, reads its inputs by coalesced
cursors, and costs O(bodies that moved), not O(all bodies).

1. **Ownership.** `SceneDb` holds a `SharedWorld` (SHARED_ACCESS.md, "Follow-up": the collab net thread note says the same). The
   editor's `Arc<RwLock<SceneDb>>` stays as the owner of everything that is not the world; world access becomes
   `scene.read()/write()` for the lock-free parts and `world.shared()` / `world.exclusive()` for the gate. This is the
   migration this plan cannot do inside the plugin.
2. **Write.** The step takes `world.shared()` once per chunk (`write_many`: one gate entry per 64 writes) or
   `g.slot::<Transform>(e)` once per body for repeated writes, and writes `Transform` rows. `Transform: SharedPlain`
   (`pulsar_scene_model`). Velocities move out of `RigidBodyComponent` into a small plain component (`BodyVelocity`,
   linear + angular, 24 bytes, align 4) that is written shared; `RigidBodyComponent`'s `linear_velocity` / `angular_velocity`
   properties become reads of it for scripts and the inspector (a change to the public component: needs a decision).
3. **Input.** The `Transform` cursor becomes `open_change_cursor_coalesced`: physics only needs the set of entities
   (`read_moves` puts them in a `HashSet`), and the coalesced cursor turns N writes of one entity into one record and
   removes the staging-lane overflow (section 7). Caveat from SHARED_ACCESS.md: coalescing "applies to every cursor on
   `T`" and loses write order and count. Readers listed in section 2 that need only the set are fine; the meshes ray scene
   cursor must be checked before the switch.
4. **No scene-wide write lock on the step.** The component phase today holds `scene_store.write()` for all components
   (`phases.rs:91`). Physics needs `&mut World` only to read rows (`read_rows`: `get`, query for `rescan`) and for
   structural work; the write-back needs the shared gate only. Split `System` execution so physics' write-back runs in a
   phase where the tick holds `world.shared()` and renderer takes `exclusive()` for its frame (writer-preferring gate:
   the renderer waits for views already inside, nanoseconds each, never for the writers' duty cycle).
5. **Self-feedback.** Keep phase 1's rule (physics' own journal entries do not reach the simulation); with a coalesced
   cursor on `BodyVelocity` the rule becomes "ignore entities whose only change is ours" by value compare, since coalescing
   drops the count the phase 1 rule uses.
6. **Overflow.** With coalesced cursors a record is per entity, so a 100 000-body frame is 100 000 entries; the 65 536
   ring is still exceeded. Coalesced cursors do not use the staging lanes, but the drain still turns set bits into ring
   records; the ring bounds it (measured, section 7.2). The real fix is not journaling physics' own writes for physics (phase 4).

## 5. What must become a shared read before a shared write is safe

In order of blast radius.

1. `Transform: SharedPlain` in `pulsar_scene_model`: done.
2. Renderer: `SceneRead::of` (`scene_renderer.rs:532-538`), `flush_gpu_mirror` (`:777-781`) and `helio_bridge::sync`
   (`:615-640`) run under `scene.read()` with plain `get`. With a `SharedWorld` inside `SceneDb` they take
   `world.exclusive()` (cheap: the gate prefers the exclusive side) or switch to `SharedView::read` for transforms.
3. `hierarchy_transform.rs:64`, `frames.rs`: world-transform composition reads `Transform` with `get`; it must either run
   under `exclusive()` or read through `SharedView`.
4. Editor interaction, inspector (`ui_scene_inspector`), `ui_level_editor` (3 crates, 13 files).
5. Plugins: `skm_editor`, `physics2d`, `voxel`, `character`, `meshes`, `splines`, `ui_editor`. Each is `get::<Transform>` in
   a plugin that is its own repository.
6. Scripts / Blueprint natives reach `Transform` through the registry's typed access; the component lifecycle
   (`.agents/COMPONENT_LIFECYCLE.md`) owns that path.
7. The shared-editing watcher and net thread (`ui_level_editor/src/core/collab/**`, `engine_collaboration`, `pulsar_state_sync`):
   owned by other work; SHARED_ACCESS.md lists the collab net thread as the first follow-up.

Because every reader is `&World`-shaped today, the safe formulation is the one SceneDB already enforces: **do not add a
shared writer to a world that any plain reader can reach.** Items 2-7 are the work of making that statement true.

## 6. Phases

| Phase | What | Gate | State |
|---|---|---|---|
| 1 | Under the existing exclusive lock: stop physics' own velocity write-back from being re-read, sent and compared on the next frame (section 1.3 item 1); benchmarks of the write-back round trip and of the shared write paths | `physics_plugin` tests for write-back, feedback and foreign-edit cases pass; round-trip cost at 1k / 10k / 100k bodies before and after in section 7 | **built** |
| 2 | `Transform: SharedPlain`; `SceneDb` owns a `SharedWorld`; renderer, hierarchy and `ui_level_editor` readers move to `exclusive()` or `SharedView::read`; no behaviour change, physics still writes under the lock | `just arch`; renderer render-regress; every file in section 5 items 2-4 compiled and tested; frame wait for `exclusive()` measured against `RwLock::read` on the forest level | `Transform` done, the rest not |
| 3 | Physics write-back through `write_many` / `SharedSlot` on `Transform` under `world.shared()`; coalesced `Transform` cursors; `BodyVelocity` split | `physics_plugin` tests; 100k-body write-back at or under the section 7 shared numbers; renderer p99 frame time no worse; no torn read in a long run (a body with a position invariant) | not started |
| 4 | Physics step off the scene-wide write lock: the component phase holds `shared()` for physics' write-back; physics' own writes are not journaled for physics (a per-entity "written by" skip) so the 65 536 ring is not the bound | phase 3 gate plus 100k bodies with no `rescan_all` per frame | not started |
| 5 | Shared-editing replication and collab readers use the same gate | owned by the collab work | not started |

Per the project rule for plans: build every phase, log non-blocking issues, resolve them in a cleanup pass.

## 7. Measured numbers

Machine: 32 logical cores, Windows 11, release, 2026-12-17, a busy desktop; other builds were running. Treat < 15 % as
noise. Benchmarks are `#[ignore]` tests in the plugin (`cargo test --release -p physics_plugin <name> -- --ignored
--nocapture --test-threads=1`, with `-p scenedb_impl -p profiling_impl --features scenedb_impl/gpu,scenedb_impl/telemetry`
so the implementation library exists, `.agents/BUILD_LESSONS.md`).

### 7.1 Phase 1: the game thread's half of a frame, N moving bodies

`runtime/writeback_bench.rs` `writeback_frame_cost`. No simulation thread: a hand-made batch is written back
(`apply`: `write_transform` + the velocity `get_mut`), then `read_moves` and `read_parts` run as `run` does. "legacy"
emulates the code before phase 1 by discarding the driver's record of its own component writes after each write-back
(the same binary, rounds alternated, median of 5 rounds; the machine was busy with other builds, so absolute times are
about 1.3-1.5x those of an earlier quiet run: 10 000 bodies measured 2.73 ms total before phase 1 on the quiet run).
Milliseconds per frame:

| bodies | mode | apply | read_moves | read_parts | total | rows re-read and sent to the simulation per frame |
|---:|---|---:|---:|---:|---:|---:|
| 1 000 | legacy | 0.150 | 0.028 | 0.113 | 0.290 | 1 000 |
| 1 000 | phase 1 | 0.148 | 0.028 | 0.089 | 0.265 | 0 |
| 10 000 | legacy | 1.718 | 0.358 | 1.817 | 3.893 | 10 000 |
| 10 000 | phase 1 | 1.602 | 0.332 | 1.025 | 2.958 | 0 |
| 100 000 | legacy | 29.8 | 0.004 | 46.3 | 76.1 | 100 000 |
| 100 000 | phase 1 | 29.6 | 0.004 | 46.5 | 76.1 | 100 000 |

* Phase 1 saves about 9 % at 1 000 and 24 % at 10 000 of the game-thread round trip, and 100 % of the re-sent rows
  (the simulation thread's own `apply` work per row is not in these numbers and is saved on top).
* **Nothing at 100 000**: two journal records per body is 200 000 per frame, past the 65 536 ring, so `read_moves`
  returns `Overflowed` at once (0.004 ms) and `read_parts` rescans every body (`rescan_all`), re-reading and re-sending
  all 100 000 rows whatever phase 1 does. This is the section 1.3 item 2 effect, measured.
* Per body, the write-back is about 130-170 ns at 1 000-10 000 bodies and 300 ns at 100 000 (cache misses): two
  `get_mut` guards (Transform, RigidBodyComponent) plus a hash insert into `self_writes`. That cost is the exclusive path's
  and is untouched by phase 1.

### 7.2 What shared writes would cost (nothing built; for the phase 3 gate)

`runtime/shared_micro.rs` `shared_write_paths`: a local 48-byte type laid out like `Transform`, no GPU mirror attached,
one pass = write every entity once, then drain the cursor. ns per entity, median of 9 passes, this busy machine.
"ovf" = passes (of 10) whose drain returned `Overflowed`.

| bodies | `get_mut`, plain cursor (today) | `shared_view` write, plain cursor | `shared_view` write, coalesced | `write_many`, coalesced | 4 threads x `write_many`, coalesced |
|---:|---:|---:|---:|---:|---:|
| 1 000 | 56 | 34 | 31 | 31 | 240 (thread start dominates) |
| 10 000 | 61 | **507** (ovf 10) | 32 | 37 | 50 |
| 100 000 | 59 (ovf 10) | **862** (ovf 10) | 27 (ovf 10) | 37 (ovf 10) | 25 (ovf 10) |

* A shared write with a coalesced cursor is about half to a third of `get_mut` per entity on one thread, with no gate
  (`World::shared_view`, which needs no `SharedWorld`).
* **A shared write with a plain cursor is 8-14 times slower than `get_mut` past one staging lane** (4 096 slots per
  writer): the writer waits on a full lane, then every drain reports `Overflowed`. A coalesced cursor is the only usable
  combination for a whole-frame batch.
* Overflow at 100 000 appears in every column, coalesced included: the ring bounds it (this answers the open question in
  section 4 item 6; phase 4's "do not journal our own writes for ourselves" is the real fix, or a rescan-free consumer).
* Four threads did not beat one at 100 000 in this harness (25 vs 37 ns, within noise and the cost of building the item
  vector each pass); this measures the harness, not a ceiling. The SceneDB hammer (SHARED_ACCESS.md) is the scaling
  evidence: 230M writes/s at 8 disjoint writers.
* Not in these numbers: the `TransformRow` GPU-mirror write that every real `Transform` write does (inside the stripe on
  the shared path, in the guard's drop on `get_mut`), the second `RigidBodyComponent` write, and the entity lookup of
  `ComponentOwner`.


## 8. Unverified

* Everything in section 7 is one machine, one day, the SceneDB side only: no simulation thread, no Rapier step, no
  renderer. The round trip costs are lower bounds of the game-thread share of a frame.
* Whether waking every sleeping body each frame under `rescan_all` (section 1.3 item 2) changes anything visible.
* The order/count assumptions of the meshes ray-scene `Transform` cursor and of the collab watcher.
* A world holding handle components in the same archetype as physics' rows was not tested.
* Nothing was run on a headset, phone or ARM target.
