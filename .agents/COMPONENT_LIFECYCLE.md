# Component lifecycle

How a component gets `construct`, `begin_play`, `tick` and `end_play`, in what order a frame runs, and how scripts and boxed
actors use the same mechanism. To write one, use `/add-component`; for the events components raise, see
[COMPONENT_EVENTS.md](COMPONENT_EVENTS.md).

```text
pulsar_component_lifecycle   the traits (Actor, WorldActor), the per-class ActorTable, the session scope
        │
pulsar_world_registry        tick_live_components: calls the tables, over the live values in the World
        │
        ├── pulsar_game      TickLoop: a play session
        └── engine_backend   EditorConstructPump: an editing session (only `construct`)
```

SceneDB knows nothing of this. It has no actor and no lifecycle.

## A class's table

A class registers one `ActorTable` with its `ClassSpec { actor: Some(..) }` in the plugin's root. It is a table of functions
per class, never an object per instance, and it isn't used while the plugin is disabled. There are two forms:

| Form | A callback gets | For |
|---|---|---|
| `Actor` | `&mut self` and the context | most classes: it can't borrow the world again by mistake |
| `WorldActor` | `&mut World` and the instance entity | classes that must see other objects, such as physics |

`#[register_component_runtime]` generates such a table from ordinary methods, and adds event handlers (`#[bp_handler]`): they
are subscribed just before `begin_play` and run before `tick`. A class has one lifecycle. Nothing checks this: two tables for
one class would both run.

Scripts can't call a lifecycle function. The crate doesn't depend on reflection or on the script VM (a test holds that), and an
audit fails a reflected method that uses one of the four names.

## When each one runs

| Event | When | Where |
|---|---|---|
| `construct` | the component was added or changed; at most once a frame per instance | editor and play |
| `begin_play` | the session first sees the enabled instance | play |
| `tick` | every frame, for each live enabled instance, by class name and then entity | play |
| `end_play` | disabled, removed, its object despawned, or the session ended | play |

- `construct` isn't run again for what a callback itself wrote. A restore, a large undo or a level load constructs each live
  instance once.
- At `end_play` after a removal the component is already gone. Keep what the end needs in the session's resources.

## The session

`SessionScope` lives as long as one play or editing session. It holds the kind (`Editor`, `PlayInEditor`, `Standalone`,
`Headless`), the level's `world_settings`, and resources by type, whose `Drop` shuts them down (physics' thread, for example).
Keep per-session state there and not in a global.

Play in the editor runs on the editor's own world, so **one session owns the world at a time**. The editor's construct pump
stops while a game has it. On Stop the game's session ends first, with every `end_play`; then the editor restores its
snapshot and constructs each instance once.

## One frame of the game

`TickLoop::run_tick` (`pulsar_game/src/tick.rs`):

1. Input, then events raised since the last frame.
2. A level switch, if one is asked for. While a level is only partly in the world, no gameplay runs.
3. What plugins do before the systems (animation), then the ECS `Schedule`.
4. The component phase: ends, `construct`, `begin_play`, handlers and `tick`, and the plugins' `System`s (physics) in their
   declared order around it.
5. Ends for what that phase removed, then a delivery of events.
6. Scripts.
7. Saves, level streaming and sublevels, ends for what scripts removed, a delivery of events, assets, and the network.

Events are queued and delivered between phases, so a handler never runs inside another callback. A component's event reaches
scripts in the same frame and native handlers in the next.

## Scripts: a class instance is a component

An object with a script class has a `ClassInstance` component, and its table (`pulsar_class/src/lifecycle.rs`) is a
`WorldActor`. Its callbacks run no script, because the scene is locked there. They post to `ClassInbox`, a session resource,
and `ScriptDriver` applies that at the start of the script phase: ends first, then changes, then new instances from parent to
child. Without a script driver, as in the editor, there is no inbox and nothing happens. At the end of a session the script
runtime ends every instance itself, in the order they started.

## Boxed actors (`NativeActor`)

A Rust gameplay object that isn't a component (generated Rust Blueprint classes, hand-written script crates) implements
`pulsar_game::lifecycle::NativeActor`. `TickLoop::register_native_actor` gives it an owner entity and an instance that carries
it, so it gets the same events from the same loop. Hot reload finds the surviving owner by its `ScriptTag` and attaches the new
code. The old object is dropped while its code is still loaded.

## What it costs

Each class's live instances are kept between frames and follow the change journals (`component_lifecycle::live`), so an
instance that doesn't tick costs nothing.

| Class | Visited each frame |
|---|---|
| no `tick` and no handlers | only instances that just became live |
| `tick` or handlers | every live instance |

`ActorTable::of_world::<T>()` always has a `tick`, even if the trait's default does nothing. A class that doesn't tick must
register `ActorTable { tick: None, ..ActorTable::of_world::<T>() }`.

| Instances (release, 4-core cloud machine) | Median frame |
|---|---|
| 100,000 idle | 1.2 µs |
| 100,000 idle and 1,000 that tick and write themselves | 0.2 ms |
| 10,000 that tick and write themselves | 2.0 ms |

The frame in which 100,000 instances begin takes about 50 ms. Callbacks run one after another on the game thread: they take the
whole world, so classes can't run in parallel without declaring what they read and write.

## In the profiler

Every step is a scope named `<Group>::<what>[::<Class>]`: `TickLoop::*` for the frame's phases, `Lifecycle::*` for the
callbacks (`Lifecycle::tick::<Class>`, `Lifecycle::System::<label>`), `Session::*`, `Script::*` and `PIE::*`. A new scope takes
the same shape. Its name never holds an entity, a path or a value, because every distinct name is kept. Use
`profiling::profile_scope!` for a fixed name and `profiling::interned_scope` for one that ends in a class name.
