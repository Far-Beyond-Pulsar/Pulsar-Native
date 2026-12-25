# NPC plugin plan (`pulsar.npcs`)

Behavior trees, tasks, navigation and senses for characters the computer plays. **Being built** since 2026-12-22;
section 11 says what exists. Interactive mockup of every screen: `mockups/npcs.html` (open it in a browser).

Statements about the engine were read from the code on 2026-12-22 unless marked *unverified*. Numbers marked
*target* have not been measured.

## 1. What the user is trying to do

Everything below follows from five questions an author asks. A panel, file or setting that answers none of them is
left out.

| The author asks | What answers it |
|---|---|
| What should it do, and what matters more? | One tree, read top to bottom: higher branches win |
| What does it know? | Memory: named, typed values beside the tree, each saying where it comes from |
| Can it get there? | The navmesh drawn on the level, and a test path to drag |
| Can it see me? | The sight cone and hearing range drawn on the selected NPC, cut by walls |
| **Why is it doing that?** | Watch a run: the live branch, live memory, and a timeline of decisions in sentences |

The last question is where authors spend their time, so it is part of the design from the first runtime phase
(the recorder is in the interpreter), not a debug view added later.

## 2. What exists

| Exists | Used for |
|---|---|
| `GraphCanvas` (Graphy), used by Blueprint, Render Graph, Material and Animation Graph | The tree canvas: cards, wires, picker, context menu, undo, clipboard |
| The Blueprint nodes, compiler (`blueprint_compiler::compile` takes a plain graph, not a file), latent calls (`wait::until`, `wait::event`) and debugger | Custom tasks and conditions, as graphs inside a behavior |
| Macro graphs' typed inputs with defaults (`SubGraphInterface`) | The model for a task's parameters |
| `CharacterComponent` (`add_movement_input`, `request_jump`, `orient_rotation_to_movement`) | Moving an NPC's body |
| Play Montage, montage events | Attacks, gestures |
| `ToolModeRegistration`, `EditorLinesRegistration`, `DebugOverlay`, `CreateEntry` | Navigation mode, gizmos, Create menu |
| `ClassSpec`, `Presentation::Facade`, `System`, `SessionScope` | Components and per-frame work |
| `collision::effects::NAVIGATION` (bit 16), reserved with no consumer | Which colliders the navmesh reads |
| `editor_task_queue`, `pulsar_findings`, `pulsar_mcp`, `StarterContent` | Build tasks, Problems, assistant tools, an example guard |

### Missing or unusable

1. **There is no usable navmesh builder.** `plugins/vendor/bake/vendor/nebula/crates/nebula-nav` describes a
   voxelise, region, contour and polygon pipeline, but its `baker.rs` collects the centres of a region's cells in scan order
   and fans triangles from their average. The result is not a surface: polygons overlap, cross holes and ignore
   walls. `agent_radius` is never read, voxelisation tests every triangle against every column, and adjacency is
   O(n²). No plugin code outside Nebula uses it. We do not build on it.
2. **Ray queries: solved on 2026-12-22**, after this plan was first written. `physics_api::world::of(world)` answers
   raycasts, sweeps and overlaps at once, from a snapshot of the last simulation run, without taking the simulation's
   lock. Scripts have `physics::raycast`. Senses use it as it is.
3. **One script per object.** The script driver tracks one class instance per entity (`ScriptDriver::tracked`). The
   runtime below it can run several on one entity (`ScriptRuntime::spawn` takes any instance id). A Blueprint task
   runs beside the NPC's own Blueprint, so the driver needs a hook.
4. **The canvas is left to right only.** Graphy has no vertical pins.
5. **A character always brings player input.** `CharacterComponent` places a `PlayerInputComponent` whenever the
   input plugin is enabled. An NPC must not carry one with a mapping, or it would follow the player's keys.
   What an empty mapping does is *unverified*.
6. **The Blueprint editor cannot be hosted.** Its compiler and its editor are for its own plugin; it publishes no
   contract through which another plugin can show a Blueprint graph or compile one.

## 3. The plugin

Repository `Plugin_NPCs`, submodule `plugins/vendor/npcs`, id `pulsar.npcs`. (`plugins/vendor/ai` is the chat
providers' plugin, so nothing here is called plain "AI".)

| Crate | Holds |
|---|---|
| `nav/` `npcs_nav` | Navmesh build, tiles, path queries, avoidance. Plain data and maths: no engine crate, tested headless |
| `behavior/` `npcs_behavior` | The `.behavior` and `.navtypes` formats, validation, the compiled tree, the interpreter and its recorder. No engine crate |
| `component/` `npcs_component` | Components, systems, senses, built-in tasks |
| `editor/` `npcs_editor` | Behavior editor, Navigation mode, gizmos |
| root `npcs_plugin` | Registrations only |

Descriptor contracts: provides `pulsar.npcs.classes` (class). Requires `pulsar.blueprints.api` (new, 5.3) and
`pulsar.physics.api`, and optionally `pulsar.character.classes`,
`pulsar.animation.classes`, `pulsar.audio.classes`. `npcs` words are added to `[kinds]` in
`architecture/layers.toml` so the kernel stays free of them.

## 4. Components

| Component | What it is | Main properties |
|---|---|---|
| `NavmeshComponent` | A box of the level that is walkable | size, bodies it is built for, detail, its file |
| `NavAreaComponent` | Blocks an area, or gives it a ground type | shape, ground type; follows its object, so a door or crate blocks as it moves |
| `NavLinkComponent` | A way across a gap: jump, ladder, door | two ends, one or both ways, cost, event raised when used |
| `NavAgentComponent` | Walks an object along the navmesh | body, walk and run speed, avoids others. Usable without a behavior (a pet, click to move) |
| `AiControllerComponent` | Runs a behavior on its object | behavior, starts by itself, this NPC's own memory values |
| `SensesComponent` | Sight, hearing, damage | range, angle, time to forget |
| `NoticeableComponent` | Can be seen and heard; says whose side it is on | team, eye and body points. NPCs and players carry it |
| `PatrolRouteComponent` | An ordered list of points | points with a wait each, loop or back and forth |

- `AiControllerComponent` is a **facade** over agent, senses and noticeable: one card, one entry in the tree.
- `NavAgentComponent` drives `CharacterComponent` by class name when the object has one, and moves the transform
  itself otherwise.
- **Create > NPC** places a character, an AI controller and the starter behavior, with no player input mapping.
- Script surface: Move To, Stop Moving, Get and Set Memory, Run Behavior, Make Noise, Report Damage. Events: sensed,
  lost, arrived, could not reach.

Later, not in the first release: activity spots NPCs reserve (a bench, cover), and a spawner.

## 5. Runtime

### 5.1 Tree semantics

| Node | Does |
|---|---|
| **Selector** | Tries branches from the top; runs the first that can |
| **Sequence** | Runs steps in order; stops when one fails |
| **Together** | Runs branches at once; ends on the first, or on all |
| **Pick One** | Random, weighted |
| **Best Score** | Highest score from memory (later) |
| **Run Behavior** | Runs another `.behavior`, passing values in |

Conditions, limits and "meanwhile" graphs are **rows on a card**, not nodes of their own: they have no order or
children, and as nodes they would double the tree's size.

- **Runs only if**: a comparison on a memory value, or a condition graph (5.3).
- **When it changes**: do nothing, stop this branch, take over from lower branches, or both.
- **Limits**: cooldown, time limit, repeat, invert, ignore failure.
- **Meanwhile**: a task graph run a few times a second while the branch runs.

Built-in tasks: Move To, Follow Route, Look At, Wait, Play Montage, Set Value, Clear Value, Send Event.
Later: Find a Spot (candidate points scored by tests, previewed in the viewport).

### 5.2 Execution

A behavior compiles to flat arrays shared by every NPC that runs it; an NPC holds only its memory and running path.
It is **event driven**: the tree runs when a task ends, a watched value changes or a timer is due. A guard walking a
route costs nothing in the tree until then.

Order in a frame: senses, trees, agents, `pulsar.character.move`, `pulsar.physics.step`, scripts. A Blueprint
task started by a tree starts in that frame's script phase; its result reaches the tree on the next frame.

Step limit: a tree gets a fixed number of node steps per frame. A tree that loops without waiting stops there and is
reported in Problems by name, rather than hanging the game.

The recorder writes what changed and its cause (value, sense, task result) to a fixed-size ring per watched NPC, in
memory only. With nobody watching it is off.

### 5.3 Task and condition graphs

**Decided 2026-12-22: a custom task is part of the behavior, not a class.** It is a Blueprint graph stored inside the
`.behavior`, listed under Yours in its node list, and any number of cards in that tree can use it.

- **Task Input** is the graph's one fixed node. It starts the graph, and it is where the task's **parameters** are
  declared: name, type, default. Each is an output pin, beside `NPC` (the object running the tree). It has two
  execution outputs: *Start* and *Stopped Early* (another branch took over; put things back).
- **Finish Task (succeeded)** ends the task. Until then it is running, so waits and montages work as in any graph.
- **On a card** every parameter is a field: a fixed value, or a memory value. Bound to memory, it is read when the
  task starts. The graph never names a memory value it was not given, so it works on any card.
- **Condition graphs** are the same with **Condition Input** and **Result (yes or no)**. They may not wait.
- Variables made inside a task graph are private to one run and fresh each time.
- Changing a parameter updates every card. Cards keep values by parameter id; a value whose parameter is gone or
  changed type is reported in Problems.

A task belongs to one behavior. To use it in another, copy it across, or put it in a small behavior and use Run
Behavior, which shares it. A project-wide task library is not planned until copying proves to be a nuisance.

**Compiling.** Each graph becomes one script module, named from the behavior's and the task's ids. Task Input is
lowered to two event handlers and one variable per parameter before the existing compiler runs, so the compiler should
need no change (*P0 proves it*). Modules are built when the behavior is saved and by packaging.

**Two additions outside this plugin:**

- `ScriptWorkRegistration` in `engine_backend::scene::game_hooks`, naming no kind: a plugin asks the driver to run a
  module on an entity with JSON parameters, to stop it, and is told how it ended. *To check:* `ScriptRuntime::despawn`
  is linear in the number of running instances, so many short tasks across hundreds of NPCs may need an index there.
- `pulsar.blueprints.api`, a contract from the Blueprint plugin: its canvas profile (node looks, catalogue, type rules)
  and its compiler, in a crate other plugins may depend on. This plugin puts them on a `GraphCanvas` of its own, adding
  Task Input and Finish Task. The profile is already separate from the Blueprint panel and its files; its node
  definitions still reach into that plugin's features, which is the work. The Blueprint plugin is `editor_only`, so only this plugin's
  editor crate may need it; a game carries the compiled modules. *To check:* how a descriptor requires a contract for
  the editor alone.

### 5.4 Senses

Rays go through `physics_api::world` (`Physics::raycast`), which answers at once from a snapshot. Sight tests distance, angle and team first and spends rays only
on what is left, within a budget per frame, nearest and most recently seen first.

A memory value can be **filled by a sense** ("nearest enemy it sees", "last sound it heard", "last attacker"). This
replaces the Blueprint wiring between senses and memory that every NPC would otherwise repeat.

### 5.5 Navigation

- **Build**: per tile, from colliders marked for navigation, on editor tasks. Moving something solid rebuilds only
  the tiles it touches. The builder is [`rerecast`](https://docs.rs/rerecast), a Rust port of Recast
  (MIT or Apache-2.0), behind one module. P0 proves that tiles built apart join at their edges.
- **Query**: our own: A* over tile polygons with ground costs, then the shortest line through them. Written here
  because it must work with streamed tiles, large coordinates and the frame budget. Long searches are spread over frames.
- **While playing**: areas cut the built tiles as they move. Tiles over ground that changes (`pulsar_solids`) are built
  again off the frame; colliders are read once ("Living ground" in section 11).
- **Crowds**: agents steer around each other by reciprocal velocity avoidance, and by a small trained network where
  it is tight ("Crowds" in section 11).
- A failed path is never silent: the agent goes to the nearest reachable point or reports why (start or end off the
  navmesh, wrong body, not connected), in the same words the test path uses.

### 5.6 Multiplayer and scale

Trees, senses and paths run only where `NetRole::has_authority()`; clients see replicated movement. NPCs far from
every player move less often, by how much of it can be seen ("Many NPCs on a server" in section 11).

*Targets:* 200 active NPCs within 1 ms of game thread time per frame; an idle tree costs no measurable time; editing
one object updates its tiles within half a second.

## 6. Files

| File | Holds | Format |
|---|---|---|
| `.behavior` | A tree and its memory | JSON, authored |
| `.navtypes` | The project's bodies, ground types and teams | JSON, authored, one per project |
| `navmeshes/<id>.navmesh` | Built tiles of one `NavmeshComponent`, which names it (as built; planned as one per level) | Binary, derived, hidden in the file drawer |

Custom tasks are graphs inside the `.behavior`, not files. There is no NPC file: a Blueprint class with
these components already is one.

### `.behavior`

```json
{
  "version": 1,
  "id": "7c1e…",
  "memory": [
    { "id": "m1", "name": "Target", "type": "object", "filled_by": { "sense": "nearest_enemy_seen" } },
    { "id": "m2", "name": "Route", "type": "object", "class": "PatrolRouteComponent", "per_npc": true }
  ],
  "tasks": [
    {
      "id": "t1", "name": "Swing Baton", "kind": "task",
      "params": [
        { "id": "p1", "name": "Target", "type": "object" },
        { "id": "p2", "name": "Damage", "type": "number", "default": 10 }
      ],
      "graph": { "nodes": {}, "connections": [] }
    }
  ],
  "root": "n1",
  "nodes": {
    "n1": { "kind": "selector", "name": "Guard", "children": ["n2", "n5"] },
    "n2": {
      "kind": "sequence", "name": "Fight", "children": ["n3", "n4"],
      "conditions": [{ "value": "m1", "is": "set", "on_change": "take_over" }]
    },
    "n3": { "kind": "move_to", "settings": { "to": { "memory": "m1" }, "within": 1.8, "speed": "run" } },
    "n4": { "kind": "graph", "task": "t1", "params": { "p1": { "memory": "m1" }, "p2": 15 }, "limits": { "cooldown": 1.5 } },
    "n5": { "kind": "follow_route", "settings": { "route": { "memory": "m2" } } }
  }
}
```

- **The tree has no positions.** Its layout is computed from the structure, so a file changes only when behavior
  does. Task graphs are ordinary Blueprint graphs and keep theirs, in the graph format Blueprints already use.
- Memory, tasks and parameters are referenced by id, so renaming breaks nothing.
- Unknown node kinds and fields are kept and saved back (a disabled plugin, a newer version), as the animation files do.
  Keys are written sorted. A newer version than the build knows is refused, never overwritten.
- References feed `asset_deps`, so "Used By" and packaging find them.

### `.navmesh`

Header (`PNAV`, version, body ids), a tile directory, then independently compressed tiles in tile-local 32-bit
coordinates with a 64-bit origin. Each tile stores a hash of its input, so opening a level rebuilds only stale tiles.
Tiles load with their sublevel. It is made by the editor and by packaging; what a game builds again is not saved. *To check:* preparers are
asked about assets today, not about what a level's components need (`.agents/ASSET_PREPARATION.md`, "Open").

## 7. Editor

House rules: the theme's tokens only, three columns, one selection shared by every panel, plain words, no panel that
repeats another. Each screen is in the mockup.

### 7.1 Behavior editor (`.behavior`)

```text
+ Save Undo Redo | Add node  Find                          Watching: Guard 2   [Edit | Watch a run] +
| Memory | Outline |  Guard --+-- Fight -------+-- Move To              | Properties of the selection |
|  Target   seen   |          |   if Target set +-- Swing Baton         |  Runs only if               |
|  Route    per NPC|          +-- Investigate --+-- ...                 |  Settings / Limits          |
| Nodes            |          +-- Patrol -------+-- ...                 |  Meanwhile / Order          |
|  search, yours   |------------------------------------------------------|                             |
|                  | Decisions: a timeline, and the reason in a sentence  |                             |
```

- **The tree arranges itself.** Order is behavior, so a card's place always equals its order. Dragging a card past
  its neighbour reorders, dragging it onto another moves it there. Nothing can be laid out in a misleading way.
- **Left to right.** Cards are wide and short, so a column of siblings reads as a priority list from the top, and it
  is the direction of every other graph in the engine.
- Every card says what it does in one line, with its real values. Reading the tree needs no clicking.
- `Tab` or dragging from a card opens the shared node picker, filtered to what fits. **New task** adds
  a graph to this behavior with Task Input and Finish Task placed, opens it, and puts its card in the tree.
- **Double-click a task card** to open its graph in the same tab; the path `Guard > Swing Baton` above the canvas leads
  back. No second file, no second save.
- **Watch a run** (while playing): choose an NPC here or by selecting it in the viewport. The live branch is lit,
  memory shows live values, the timeline scrubs back. The tree stays editable; saving restarts it on running NPCs.
- Problems use the shared panel: a missing value, a branch that can never run, a parameter that is gone.

On `GraphCanvas` the wires are derived from structure and the profile maps moves to reorder edits. *To check in P0:*
whether the canvas lets a host own positions during a drag, or Graphy needs a small "arranged" mode.

### 7.2 Level editor: Navigation mode

A tool mode beside Level Edit, with four tools: **Test path**, **Block area**, **Paint ground**, **Add link**. The
navmesh is drawn on the level, for one body at a time. Test path is the default: drag A and B; it shows the route,
length and time, or the reason there is none. The left panel lists what the level has; properties are the ordinary ones.

The outline and path use `EditorLinesRegistration`. The filled surface needs a small overlay pass, designed under the
`helio-architecture` skill in P1.

### 7.3 A selected NPC

The normal Properties panel shows the AI Controller card: behavior (with Open), team, the memory values its behavior
marks "per NPC", senses, movement. The viewport draws sight cut by walls, hearing range and its route, whose points can be
dragged. While playing, the current task is written above it.

### 7.4 Navigation types (`.navtypes`)

Bodies drawn to scale beside a step, ground types with colour and cost.

### 7.5 A task's graph

The Blueprint canvas inside the behavior's tab, with the same nodes, breakpoints and stepping. The left panel is the
task's parameters and private variables; selecting Task Input edits the parameters in Properties. While watching a run,
opening a running task shows its live wires.

### Assistant tools (MCP)

`behavior_format`, `behavior_read`, `behavior_write`, `nav_test_path`, `npc_list`, `npc_why` (the recorder's sentences).

## 8. Phases

Each ends with its gate. Issues that do not block are logged here and fixed in a last pass.

| Phase | Builds | Gate |
|---|---|---|
| **P0** Spikes | rerecast tiles; a task graph compiled and run beside an NPC's own class; the Blueprint canvas hosted in another tab; a batched ray; an arranged tree on the canvas | Five small programs; this plan corrected by what they show |
| **P1** Navmesh | `npcs_nav`, `.navtypes`, `.navmesh`, areas, links, Navigation mode | Test path right on a level with stairs, a gap and a door; moving a crate updates only its tiles |
| **P2** Movement | `NavAgentComponent`, routes, avoidance, Move To for Blueprints | 50 characters cross in a doorway without jamming |
| **P3** Behaviors | `.behavior`, interpreter, recorder, the editor, built-in tasks, Create > NPC | A patrolling guard made without a Blueprint, watched live |
| **P4** Task graphs | the kernel hook, `pulsar.blueprints.api`, Task Input, parameters, conditions, New task | A task interrupted mid-swing cleans up; breakpoints work |
| **P5** Senses | ray service, senses, teams, memory filled by senses, gizmos | The mockup's guard, start to finish |
| **P6** Shipping | packaging, authority in multiplayer, distance bands, starter content, MCP tools, docs | Packaged game matches the editor; section 5.6 targets measured |
| **P7** Later | Find a Spot, Best Score, activity spots, spawner | Planned when P6 is done |

## 9. Decisions to confirm

| # | Decision | Recommended | What it costs |
|---|---|---|---|
| 1 | Tree direction and placement | **decided 2026-12-22: left to right**, arranged by the editor | No free placement; people used to top-down trees must adjust. Top-down would need vertical pins in Graphy, for every graph editor to carry |
| 2 | Where memory lives | **decided 2026-12-22: inside the `.behavior`** | Two trees cannot share one definition; Run Behavior passes values instead |
| 3 | Navmesh builder | **decided 2026-12-22: depend on `rerecast`** (it passed P0), write our own queries | An outside dependency in a core path, kept behind one module |
| 4 | One plugin or two | **decided 2026-12-22: navigation inside this plugin**, as its own crate | A game that wants only pathfinding also enables NPCs. Splitting later changes ids in saved levels |
| 5 | Additions outside the plugin | **decided 2026-12-22: all three**: `ScriptWorkRegistration` in the kernel; `pulsar.blueprints.api`; rays in physics (already there) | Public contracts to keep |
| 6 | What a custom task is | **decided 2026-12-22: a graph inside the behavior**, with a Task Input node and parameters | A task is not shared between behaviors except by copying or Run Behavior |

## 10. Unverified

- What a `PlayerInputComponent` with no mapping does on an NPC.
- Whether a component can show properties that depend on an asset (an NPC's memory values) through the property
  editor registry.
- The performance targets.
- How a plugin loaded as its own library shares the navmesh with physics and scripts: only through the world and
  session resources, never statics (`.agents/BUILD_LESSONS.md`).

## 11. As built

### P0 (2026-12-22)

| Question | Answer |
|---|---|
| Do `rerecast` 1.0.0 tiles built apart join? | Yes. 20 generated scenes (rolling ground, boxes, stairs, platforms above ground), 720 tiles of 9.6 m: 99.6% of the 67,122 seam cells that are walkable on both sides join, none joins where there is no ground. The rest are dead-end slivers against an obstacle, all but one a single cell (15 cm) deep |
| What does a tile cost? | 1 ms on average, 2 ms at worst, on the author's machine in release |
| Does it pull in C++? | No. Pure Rust, seven direct and indirect runtime crates |
| Can a task graph run beside the NPC's own Blueprint? | Yes (`npcs_behavior`'s `tests/task_graph.rs`, 4 tests). The guard's own script and its task run on one object until the task finishes; stopped early, it tidies up and the next run starts fresh; a breakpoint names the author's node; a wire to a deleted parameter is reported at its node |
| Can the tree arrange itself on `GraphCanvas`? | By reading: yes, with no change in Graphy. A drag reaches the host as an edit of `MoveNode` commands, which it can answer with a new order and new positions. Not run yet (P3) |

**A trap for the tile code:** a polygon edge lying on a tile's border is not always a way into the next tile. An
obstacle's edge can lie exactly there. Join two tiles only where both have an edge, at heights within one step.

### P1 Navmesh

**Where it is.** `npcs_nav` (tiles, paths, crossings, the file; no engine crate), `npcs_component` (the three
components, `.navtypes`, `navigation::follow` that a game and the editor both run each frame, the `NavmeshBuilder` and
`save`), `npcs_editor` (the Navigation mode, its panel, the overlay),
`npcs_plugin` (registrations). The test over real colliders is `plugins/installed/tests/npcs.rs`.

**What differs from the plan**

- A navmesh component names its own file, so a sublevel brings its tiles along and two people editing two parts of a
  world do not write one file. The property is an asset path: that is how a packaged game gets the file.
- Areas are not built into tiles. They are cut into the built tiles, in the editor as in a game, so there is one way to
  apply them and moving one never rebuilds. "Changes while playing" is therefore not a setting.
- Colliders are read by class name and property (`pulsar.physics.classes`); the plugin links no physics crate. Only what
  stands still is ground: not triggers, not what a dynamic or kinematic body or a character carries.
- Tools are chosen in the panel, not the toolbar: the level editor does not route a mode's toolbar widgets back to it.
- The surface is drawn by a triangle layer beside Helio's editor line layers (`EditorLines::poll_triangles`), not by a
  pass of its own.

### P2 Movement

`NavAgentComponent` (`component/src/agent.rs`) plans a path, follows it and steers around other agents. It moves a
`CharacterComponent` when its object has one. Move To, Follow and Stop are script methods, so a Blueprint can use an
agent without a behavior. A card's pace and stopping distance hold for that trip only (`agent::Trip`); the component's own
settings are never written. Someone blocked gives up after about 10 s, or a minute among others who are also on their
way, so that a queue at a door does not close it.

### P3 Behaviors

`npcs_behavior` holds the file (`document.rs`), the kinds of card (`kinds.rs`), the flattened tree (`tree.rs`) and what
it decides (`runner.rs`); none of it knows the engine. `npcs_component` runs it (`controller.rs`, `tasks.rs`) and reads
files on a worker (`behaviors.rs`). The editor is `editor/src/behavior/`. Only the authority runs behaviors.

### P4 Task graphs

A task is a Blueprint graph inside the `.behavior`, compiled through `pulsar.blueprints.api` (`BlueprintGraphs`,
provided by the Blueprint editor). The editor compiles when it reads the file; a game never compiles, it reads the
modules packaging wrote. There is no store of compiled modules on disk in a project.

### P5 Senses

`SensesComponent` and `NoticeableComponent` (`component/src/senses.rs`): sight, hearing, damage reported to it, teams. A memory
value can be filled by a sense. How it is done for thousands: "Senses at scale" below.

### P6 Packaging

The packager follows a property only if its name ends in `_asset` (or its type is one the kernel knows), so the
properties are `behavior_asset` and `tiles_asset`. A `.behavior` ships with the files its cards name rewritten to where
the package puts them, and its graphs beside it in `<file>.graphs/<task id>.pvm`. A `.navmesh` brings
`Navigation.navtypes` along. Held by `plugins/installed/tests/npcs_package.rs`.

### Living ground

Ground that can be dug or built on is walked on as it is now, in the editor and while playing.

- **Contract.** `pulsar_solids` has one more question, `SolidSource::footing`: where something could stand, trees and
  rocks included, as columns (`Footing::Known`), not known yet (`Loading`), or read through its components
  (`Components`, the default: physics' colliders are, so they are not counted twice). `component/src/ground.rs` asks it.
- **Tile.** `npcs_nav::Columns` fills the heightfield before the triangles of the colliders do, so ground, floors and
  props meet in one tile. Slope comes from the columns beside. A tile's stamp mixes in its columns only where there is
  such ground, so older `.navmesh` files stay valid.
- **Who builds.** One `NavmeshBuilder`: a scene subsystem in the editor (editor tasks), and in a game the plugin's tick
  (`build::play`), because a server has no scene renderer to install subsystems. A game builds on threads that no frame waits
  for (`editor_task_queue::pools::spawn_background`): on the ones ticks use, each tick waited for the tiles before it. A game reads
  colliders once, then follows only the ground. A packaged level without such ground still builds nothing.
- **Order.** Tiles that were dug are a job of their own, before the rest. The old tile stays until the new one is there.
  Agents look again when their way changed, those that lost it first.
- **Editor.** Test Path and the other tools point at the navmesh as well as at colliders (`Navmesh::hit`), so they work
  on terrain.

Measured in a release build on four cores (`npcs_voxel.rs`): an NPC has another way 84 ms after its way is dug; the
longest frame of navigation and movement is 0.6 to 1.8 ms while that goes on, 0.4 ms otherwise. 36 tiles of woods are
built in 4.6 s off the frame.

Not built: worlds larger than their navmesh box (planets are walked on all round, see "Planets").

### Planets

Whatever pulls toward its middle (`pulsar_gravity::Well`) is walked on all the way round, by the navmeshes that fit
their level. Nobody sets anything.

- **Maps** (`npcs_nav::ball`). A ball is six flat maps, the faces of a cube, cut into tiles as the level is. A tile is
  built, stored and searched as in the level; where a map ends, tiles join those of the next. So there are two kinds of
  points: on a *map* (`Place::point`), and in *space* (ends and corners of ways, relative to the planet's middle). Ways
  are measured in space. On a flat grid both are the same and nothing is computed.
- **Frame** (`component/src/planets.rs`). Navmeshes, agents and crowds of a planet are in its frame. When it moves or turns
  nothing is built, and whoever stands on it goes along. `Ground` turns the one into the other, for the level too.
- **What is built** (`component/src/build.rs`, `Cover`). Ground within 64 m of an agent and 32 m of
  its way, up to 1024 m ahead, the nearest first; it is let go 64 m further. An agent whose way ends where ground is still to come waits there. These
  tiles are not saved in the `.navmesh`.
- **Far goals** (`component/src/agent/search.rs`, `stage`). A goal that is further, or whose ground is still to come, is
  gone to in stages of up to 512 m along the straight way there, each to the furthest place with ground to go on.
- **Who else asks which way is up**: senses, hiding places, groups, the Look At task and what the editor draws.
  Characters are steered in the frame they stand in.
- **Crowds**. One crowd may be partly in the level and partly on planets; people avoid each other across the edge of a map.

Tests: `nav/tests/ball.rs` (whole small planets) and `plugins/installed/tests/npcs_planets.rs` (a voxel planet in a level).

Limits: a goal is a point of the world when it is given, taken into the planet's frame on the agent's next turn. An NPC that is not
sent anywhere should be a child of a planet that moves. Sight on a planet asks physics only, so hills that are not
colliders hide nobody. A stage does not see what is behind it: an obstacle wider than the ground that is built along
the way (about 60 m to each side of it) ends the way.

### Long routes

An NPC can be sent across a whole level, and thousands to one place.

- **Search** (`nav/src/path.rs`). A* over polygons that leans towards the goal by up to 10% when the way is long (from 50
  to 200 m). It goes on while the ground changes, and fails only when its own way did.
- **Islands** (`nav/src/islands.rs`). Each tile keeps its parts and which parts of other tiles they lead to;
  `Navmesh::settle` joins them after a change. A goal on another island is replaced by the closest place on the
  walker's own before the search begins. Crossings count both ways here, so behind a one-way crossing the search itself
  finds out.
- **Shared ways** (`nav/src/ways.rs`). Of the agents that go to the same polygon the first looks for a way; the others join
  it where they meet it, and add theirs. They are kept for 3 s.
- **Frame** (`component/src/agent.rs`, `search`). On all cores, 1 ms to begin searches and 1 ms to go on with them, those
  who lost their way first. An agent looks again when its own way was built over (`Route::is_stale`) or its goal moved,
  and 3 s after a change elsewhere, in case that made a shorter way.
- **Tried and dropped.** A coarse graph of the gates between tiles: 9 ms where the polygons took 4 ms.

Measured (`cargo bench -p npcs_nav --bench routes`: 1 km² of hills, woods and houses, 134,113 polygons, four cores):
0.7 km takes 0.34 ms at the median, 1 km 0.58 ms (95%: 1.84 ms), a goal out of reach 0.9 to 1.8 ms. A way is 0.7% longer
than the shortest on average, 2.5% at most; sharing adds 0.2% for a crowd that sets off together and 1% from all over the
level (9% at most). 1,000 agents from one crowd over 1 km: 42 ms of planning in all, 1.6 s alone. Islands after one tile
changed: 0.56 ms.

### Crowds

Ten thousand agents move in one frame, and a corridor or a door full of them clears.

- **Who is near** (`nav/src/crowd.rs`). A hashed grid of 2 m squares, a row's squares side by side; each agent looks at its
  eight nearest on its floor.
- **Steering.** In the open the formula of `nav/src/avoid.rs`. Where three others are within 1.3 m, or someone among
  others gets nowhere for half a second, a network of 2,626 numbers (`nav/src/steer.rs`, `nav/steer.net`), eight agents at
  a time. It is not used beside whoever does not give way, such as a player. Other sizes and speeds are scaled to the body
  it learned with. What it answers is limited to 8 m/s², those who touch are pushed apart, and the navmesh still keeps
  everyone on the ground.
- **Training** (`nav/training/steer.py`, a quarter of an hour on four cores). It walks made-up crowds and follows what went
  wrong back through time; there are no recordings of anyone. A test holds the Rust side to the answers of the Python one.
- **Frame** (`component/src/agent.rs`). An agent decides 20 times a second, not all in the same frame, and moves every
  frame, or less often where that cannot be seen ("Many NPCs on a server"). A frame reads the world, steps the agents in groups of 256 on every core and writes their transforms in batches.
  An agent's state is borrowed where it lies (`OnItsWay`), not moved out and back.
- **Tried and dropped.** The network everywhere: no better in the open, and three times the cost of the formula. Sorting
  the agents by place each frame: it cost more than the memory it saved.

Measured in a release build on four cores of 2.1 GHz (`npcs_plugin`'s `tests/crowd.rs`, `ten_thousand`): 10,000 agents over
300 x 300 m, all on their way, take 3.2 to 3.9 ms a frame at the median and up to 6 ms (168 ms before this). That is
for plain objects: a `CharacterComponent` walks by itself in physics, which is not in this number and has not been
measured with thousands.

| Scene (`cargo bench -p npcs_nav --bench crowds`) | Time against walking alone | Overlapping, seconds each | The same, formula alone |
|---|---|---|---|
| 160 both ways in a 5 m corridor | 1.17x | 0.5 | 1.74x, 19 |
| 50 both ways through a 2.4 m door | 2.2x | 1.5 | 3.3x, 14 |
| 200 out of one 2.4 m door | 1.6x | 6.5 | 1.7x, 12 |
| 80 in a circle swap sides | 1.18x | 0.0 | 1.5x, 4.4 |
| 400 every way in the open | 1.16x | 0.3 | 1.1x, 0.0 |

### How an agent moves

An agent gets to its speed, to a stop and to another direction at `acceleration` (20 m/s²; a character at its own), and
brakes in time for the end of its way. Whoever put a `pulsar_scene_model::motion::Course` on its object, which its
animation does for motion matching, is told the next four seconds of its way each frame, corners and the end included
(`agent.rs`, `say_courses`). An agent gives up after 8 s of getting nowhere; time spent among others who are on their way
counts for less, so a queue may stand for a minute.

At 10 m/s² crowds that cross in a door and a corridor took a tenth longer and came closer to each other (24 crossings
each); at 20 they took 4 percent longer than with none.

### Senses at scale

Everyone who has senses looks and listens on all cores (`component/src/senses/look.rs`).

- **Turns.** An NPC looks and listens every 0.15 s, not all in the same frame. A frame spends 1.5 ms on it; when there are
  more than that is enough for, those who waited longest go first, so a battle of thousands makes them slower to notice
  instead of the frame longer.
- **Who.** A hashed grid of 8 m squares (`nav/src/squares.rs`, the one crowds use too) gives who is within sight; side,
  distance and angle are asked before any ray is. An NPC minds the 24 nearest enemies before it: the four nearest at each
  look, four of the others in turns. With more than 24 before it, those further off go unnoticed.
- **Through what.** Two questions: the ground's (`nav/src/sight.rs`) and the colliders' (`Physics::raycast`). Physics keeps
  terrain only around bodies, so the ground answers from a small record of its own per navmesh tile, read from the columns
  the tile is built from. Where someone digs, a view opens as the way does. It exists where a navmesh is; elsewhere only
  colliders hide anything. Cells are 30 cm wide, and what is in the same cell as an eye does not hide.
- **Hearing.** A noise is kept for a second, until everyone has had a turn, and an NPC tells of the loudest since it last
  listened, one a turn. How it spreads the audio plugin says (`audio_api`): the first NPC near enough to hear a noise has
  it asked for, one search off the frame serves all of them, and they hear it at their next turn, 0.1 to 0.3 s after it
  was made. It comes around corners, by doors that are open and through walls by what they are made of; one that comes
  out of a portal is looked for at the portal. Where nobody answers (no audio plugin, more than 64 noises asked about at
  once, or half a second gone by) it goes straight, and through something solid half as far. The audio plugin also tells
  which noises the level itself makes (`Noises::take_made`): steps, hits, and Audio Sources that carry. Steps and hits
  count as those of the character they are of, and one who is on no team makes none that are minded: passers-by would go
  and look for each other.
- **Tried and dropped.** Asking the voxel world for each ray: 15 to 23 microseconds where bricks are loaded, and it loads
  those that are not. A question of its own to physics that ends at any hit: a tenth faster than `raycast` on four cores.

Measured in a release build on four cores of 2.1 GHz. 10,000 checks through ground take 3.5 to 7.8 ms on one core for looks of
up to 10 to 200 m, over 1 km² of hills, woods and houses (`cargo bench -p npcs_nav --bench sight`); that ground is 34 MB
and is read in 43 microseconds a tile. 10,000 rays among 5,000 colliders take 8.1 ms on one core and 2.0 ms on four. Both
together: about 3.3 ms on four cores. 10,000 NPCs of two teams mixed over 300 x 300 m, all with enemies in sight, take 2.6 to
2.9 ms a frame at the median and up to 4.5 ms, and each looks three to four times a second (`npcs_plugin`'s `tests/senses.rs`, `ten_thousand`). A view through a
ridge opens 135 ms after it is dug away.

### Many NPCs on a server

A server has every NPC of the level and no screen. 250 players and 10,000 NPCs that patrol, wander and chase hold its 30 ticks a second on
four cores that the players' side of the test uses too: a tick takes 23 ms at the median and 32.5 ms at most in 99 of 100, of 33.3 ms
(`.agents/MULTIPLAYER_LOAD_TEST.md`, `just net-bots --npcs`). It took 54 and 72 ms before the four things below.

- **An NPC decides when something happened to it** (`component/src/controller.rs`). `Brain::is_due` asks, on every core and without
  changing anything, whether a task ended, a time has come, what it senses changed or a script wants something. Only those are taken
  out and run, for at most 1.5 ms a frame, those who waited longest first. Of more than 1,000 NPCs each is asked every third frame.
  A tree is told how long it was since it was last run, so its times are right.
- **An agent moves when it can be seen to** (`component/src/agent/turns.rs`). With more than 500 agents, one waits until its step is
  about to show from where the nearest player is: 2 mm for each metre between them, 4 mm on a server, a quarter of a second at most. It
  takes the same way at the same speed, in longer steps. Between turns it is a small slot in one array, moved on with its velocity so
  that others keep clear of it, and nothing else of it is read. Characters move every frame. So does everyone when nobody is known to
  look, which is what a server without `SensesComponent`s has.
- **Who counts as a player** is whoever has a `PlayerInputComponent` or is of the team "Player", with the camera of the local screen. The
  server's network session knows better where each player looks from and does not say so to the world yet.
- **Nobody looks through their own team** (`component/src/senses/look.rs`). Each team has a grid of its own, for up to 16 teams.

### Ready to use

Someone new gets an NPC that does something without learning the plugin first.

- **Create menu** (`component/src/presets.rs`, `editor/src/create.rs`). *NPC* strolls about, *NPC guard* walks a square of 4 m and
  chases the player. Each has senses, a team ("NPCs"), the animation plugin's example person for a body and, when the level has
  none, a navmesh object beside it. One undo step. The person's graph fills its `Speed` from how the NPC moves
  (`ANIMATION.md`, "Parameters that follow the character"), so nothing connects the two. Without that plugin the body is two of
  the engine's own meshes.
- **A navmesh that fits** (`NavmeshComponent::fits_level`, `component/src/build.rs`). Its box follows the level's colliders and,
  over ground that is not colliders, 96 m around its NPCs, up to 1,024 m from the object in each direction. It grows in steps of 32 m
  on the tiles' own grid, so the tiles it had are kept. The editor writes the box into the component; a game reads it.
- **Behaviors** (`assets/behaviors/`, served read-only as `plugins/NPCs/behaviors/`): `Wander`, `Patrol`, `Guard`, `Chase`, `Flee`.
  A *Follow Route* card without a route walks the NPC's own `PatrolRouteComponent`, placed where the NPC began.
- **Good spots** (`component/src/spots.rs`). *Wander*, *Take Cover*, *Get Away* and *Get A View* draw 32 places on the NPC's own
  island, rank them, and look for a way to the best six at most; a way three times longer than the straight line, or one that passes within 2 m of
  the threat, does not count. A choice takes 10 to 16 microseconds (`npcs_plugin`'s `tests/spots.rs`).
- **Groups** (`component/src/group.rs`). `NpcGroupComponent` copies its object with its children, 16 a frame, and counts itself down to
  one, so a saved game does not copy again.
- **Players** (`component/src/senses/player.rs`). An object with a `PlayerInputComponent` and no `NoticeableComponent` is given one,
  of the team "Player".
- **Watching** (`component/src/show.rs`, `src/watch.rs`). F9 in Play and in Build & Run (`pulsar_content::is_shipped` is false) draws, over the 40 nearest NPCs within 80 m, the way
  each goes, how far and wide it sees and hears, whom it sees, and the branch of its tree that runs ("Fight > Chase"). The engine has no
  text for debug lines, so the letters are strokes of their own (`show/letters.rs`). The editor draws the same of a selected NPC.

- **Watching in the behavior editor** (`component/src/watch.rs`, `behavior/src/why.rs`, `editor/src/behavior/watch.rs`). *Watch*
  lists the NPCs of the open levels, and of the games that Build & Run started, that run the file. The one chosen is looked at ten times a second while the level is
  played: its cards light up, its memory shows what it holds, and under the tree is what it does, why it does nothing that comes first
  ("Fight needs Target is set") and its last decisions. It is known by its id, so it is watched again after Stop and Play. A brain
  keeps its decisions (512 at most) for a minute of the game after it was last looked at; a look sets just a flag, for the game that Play
  runs is another library in the same world. It waits for no lock: if the game is in a step, the next one sees it. A game in a process of
  its own is asked over its line (`engine_backend::services::game_line`, `watch::Question`): who runs the file, once a second, and what
  the chosen one thinks. It answers between two ticks, paused or not.
- **Bodies and ground** (`editor/src/types.rs`, from the Navigation panel). Bodies drawn to one scale between the steepest slope and
  the highest step they take, kinds of ground with colour and what a metre costs. Open levels follow the saved file
  (`navigation::file_changed`): costs at once, a body that changed has its tiles built again.
- **An assistant's tools** (`editor/src/ai_tools.rs`, in the chat panel and over MCP): `behavior_format` (cards, settings, layout of
  the file), `behavior_read`, `behavior_write` (refused with the reasons if it could not run; one undo step if the file is open),
  `npc_list`, `npc_why`, `nav_test_path`.
- **What an NPC remembers is in its component** (`AiControllerComponent::remembers`): the behavior a script gave it and every value of
  its memory that is neither a sense's nor as it began, objects by their id. It is written when it changes, so a saved game and the next
  server of a shared world have it, and applied when the behavior begins there. A server that hands an NPC on takes its word
  again when it comes back. What it was in the middle of is not kept: it decides again.

### Checks

In `plugins/installed/tests` (release; how to build them is in `.agents/BUILD_LESSONS.md`): `npcs.rs` (navmesh over real
colliders, saved and read back; a cart, a character, a link; 50 agents through one 2.4 m door both ways; senses),
`npcs_behaviors.rs` (a guard patrols, chases, sets and clears memory, goes back, reloads a saved file) and
`npcs_package.rs`, `npcs_presets.rs` (a new guard patrols and catches the player, one NPC becomes twenty) and `npcs_voxel.rs` (voxel ground: dug in the editor, saved and read back; dug while playing; woods).
Dug ground without a terrain plugin, as a game: `npcs_plugin`'s `tests/ground.rs`; crowds in a corridor and a door:
`tests/crowd.rs`; getting going, braking and telling the way: `tests/pace.rs`; hills and walls that hide and muffle: `tests/senses.rs`. The tree alone: `npcs_behavior`. Paths and
avoidance alone: `npcs_nav`.

The Navigation mode and its overlay have not been looked at in the running editor. The behavior editor has, in its
standalone example.

### NPCs in a multiplayer game

Every NPC with a controller, or that was sent somewhere, is one players near it have; nobody sets that up
(`pulsar_class::replication::Replicated`, which the plugin puts on it; a Replication component on the object can say
otherwise). Players' machines do no AI work.

The copies a group makes are not in the level, so each says which object it is a copy of (`CopyOf`), and a player's
machine makes it from its own level file with all that is on it and in it (`MULTIPLAYER_GAME_PLAN.md`, section 23).
Players on other machines are noticed like the one here, and NPCs near any of them move most often.

`plugins/installed/tests/npcs_multiplayer.rs`: a server and two players over 50 ms each way with one datagram in
twenty lost. A guard on patrol and a group of six stay within 0.27 m of where the server has them, and a player who
joins after the group's first is gone still gets the other five whole.

`plugins/installed/tests/npcs_zones.rs`: a level that two servers share. A guard whose round leads over the edge goes back
and forth between them, is never on both, keeps its round and what it was told; a group is made once.

### What NPCs may cost

`project.npcs.frame_ms` (Project Settings > NPCs, 8 ms by default, shipped with a game) is the most milliseconds of a frame
NPCs take; `npcs_component::budget` divides it: walking half, finding ways a quarter meanwhile, looking and deciding three
sixteenths each, cutting the navmesh an eighth. Looking, deciding, finding ways and cutting stop when their time is up and
go on in the next frame with who waited longest. Walking cannot stop: when a frame of it took longer than its half, NPCs more
than 15 m from every player look around less often (`agent/turns.rs`), at most a quarter of a second apart, until it
fits, and more often again when a quarter of the time is left. Between those turns they go on over the navmesh as they did,
in steps as small as ever, so nobody is seen to jump. Up to 500 walkers all move every frame.
Measured on four cores with 10,000 on their way and a player among them: 1.8 ms at 4 ms and at 16 ms, 1.3 ms at 1 ms, which
is the least they can take.

### Not built

- A task graph's live wires while its task runs. Watching a game on another device: its line is for this machine only.
- Senses and routes are drawn for a selected NPC but cannot be dragged; an editor for one NPC's own memory values.
- Class macros are not offered inside task graphs.
- Test Path shows length, not time. Crossing a link plays no animation.
- An idle agent pushed aside does not walk back.
- A collider that names a mesh file is not ground (physics does not simulate it either).
- Text is English only; other plugins ship 16 languages.
