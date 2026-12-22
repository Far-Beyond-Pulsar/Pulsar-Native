# Saved games

A script calls **Save Game** with a slot name and **Load Game** to go back. Everything that changed since
the level loaded is saved: objects moved, changed, destroyed and spawned, their components' values, and
every script's variables. Nothing has to be marked, and nothing has to be written per class.

Code: `crates/core/pulsar_game/src/save/` (the save itself), `tick/saves.rs` and `tick/levels.rs` (when it
runs), `scripting/driver/restore.rs` (script variables), `crates/core/pulsar_class/src/save_rule.rs` (what
is kept). No plugin takes part: components are saved through reflection and serde, like in a level file.

## Using it

| Node (category Save Game) | Native | What |
|---|---|---|
| Save Game | `save::save(slot)` | Save to a slot, replacing what it held |
| Load Game | `save::load(slot)` | End the level and go back to the saved one |
| Delete Save | `save::delete(slot)` | An empty slot is no error |
| Does Save Exist | `save::exists(slot)` | |
| Get Save Slots | `save::slots()` | The slots in use, the newest first |
| Get Save Level, Time, Play Time | `save::level_of`, `time_of`, `play_time_of` | For a load menu; read from the file's head |
| Get Play Time, Get Loaded Slot | `save::play_time()`, `loaded_slot()` | Of the running game |

Saving and loading take more than a tick, so two events say how they went: `GameSaved { slot, error }` and
`GameLoaded { slot, error }`, with an empty `error` when it worked. A failed load leaves the game running as
it was. A slot name is 1 to 64 letters, digits, spaces, `-` or `_`.

A host written in Rust calls the same on `TickLoop`: `save_game`, `load_game`, `delete_save`, `save_store`,
and `set_save_dir` to keep the saves elsewhere (tests do).

### What is kept, and how to change it

`pulsar_class::save_rule::SAVED_BY_DEFAULT` is the rule, in one place. It is `true`: what changed is saved.
Set to `false`, only what opts in is saved.

A **Save Game component** (`SaveGameComponent { saved }`) on an object or in a class says otherwise for that
object and everything under it. The nearest one decides. It starts as the opposite of the default, so adding
it is enough to change the answer.

Never saved: objects marked `Transient`, those of a sublevel (`LevelInstanceMember`), and the game
instance's own objects. The variables of the game instance and of global scripts are saved.

## Design

**A save is a patch of the level file, keyed by StableId.** It says which of the level's objects are gone,
which are new and what they are made from, and which values differ. Loading a save loads the level, patches
it, and lets the ordinary level load do the rest. So:

- an object nobody touched is not in the save, and takes the values of the level as it is now: a level
  fixed after the game shipped is fixed in old saves too;
- a value the player changed wins over a newer level;
- a component field added later has its default in an old save, and one removed is ignored;
- script variables go through the same migration as a script reload (ids, versions, the `migrate` hook).

### Saving

1. `ChangeTracker` (`save/track.rs`) follows the changes as they happen: SceneDB journals every write to a
   component type someone reads, and the tracker reads the journals once a tick, before the change window
   closes. The cost follows what changes and not what the level holds. A journal that ran over marks the
   whole class as changed; the save is then slower to make and still exact.
2. After the script phase, `capture` clones the changed objects and the script variables. This is the only
   part on the tick. Nothing is encoded or compared there.
3. The `save-game` thread reads the level file again, builds what the level and its classes say
   (`encode`), and keeps only the fields that differ. It writes the slot. One job runs at a time, in the
   order asked. A load waits for the saves before it, and the end of the session waits for all of them.

### Loading

1. `load_game` reads the slot's head at once. An empty, damaged or newer slot is refused there, and the
   game goes on.
2. The level loads as for Load Level (`tick/levels.rs`), except that the worker patches the level file: it
   drops destroyed objects and adds spawned ones. Physics, meshes and voxels never see an object that
   should not be there.
3. When the level's components are attached, the stage `Restoring` writes the saved values, some each tick
   within the level load's time budget.
4. In the first script frame the variables are put back, `begin_play` runs, and they are put back again
   with the values: `begin_play` sets up a new game, and must not undo the saved one. What it asked to
   spawn is dropped when the save has it already. Then `GameLoaded` is sent.

### Levels that stream

A level can hold only the objects near the viewer (`.agents/LEVEL_STREAMING_PLAN.md`). A save is still of the
whole level, and is the same whether the level streams or not:

- **Gone is not destroyed.** The tick reads the journals just before and just after cells come and go
  (`SaveFlow::around_streaming`), so what the streaming did is told apart from what play did: an object that
  arrived is the level's, one that left is not in the save, and one play destroyed is, also after its cell
  left.
- **What the save speaks of stays in the world.** The loaded level keeps out of its cells every object whose id
  is anywhere in the save (`SaveData::strings`, `split_for_streaming(kept)`): the changed ones, what hangs
  under them, and what a script variable refers to. The saved values are therefore written once, and are not
  lost when the player walks away. The price is that these objects no longer leave.
- **The game goes on where it was seen from.** The save has the positions the level streamed around
  (`viewed_from`), and the cells around them are in before gameplay starts.

### The file

`<slot>.save`, and the save before it as `<slot>.save.old`: a header with a checksum, a small JSON head for
a load menu, and the JSON body compressed with zstd (`save/store.rs`). The new file is written beside the
slot and swapped in whole. A file whose checksum is wrong is not loaded; the previous one is, with a
warning. A file of a newer format is refused and left alone.

| Game | Folder |
|---|---|
| Packaged | The player's data folder for the project's name, `saves/` in it |
| Play in the editor, `cargo run` | `<project>/.pulsar/saves/` (declared in `engine_fs::disk_budget`) |

Player saves are never deleted by the engine. The declared limit of `.pulsar/saves` only warns.

## Cost

Measured on a 4-core cloud machine, release build, a world of 20,000 objects with one component each, no
renderer (medians of 50 ticks). "Change" is a move and one property write.

| Objects that change every tick | Following the changes, a tick | Making a save, on the tick |
|---|---|---|
| 0 | 0.001 ms | 1 ms |
| 1,000 | 0.06 ms | 3 ms |
| 20,000 | 1.2 ms | 71 ms |

"Following" is what the journals add to the writes plus reading them. A save's cost on the tick is the clones:
it grows with how many objects differ from the level, not with how many there are. A game where tens of
thousands of objects differ gets a visible hitch when it saves; spreading the clones over ticks would need a
consistent picture of the world across them, and is not built. Comparing and writing are on the worker, and
were not measured. Neither was a real level.

## What is not saved

- **Multiplayer clients** cannot save or load; the server can.
- **Script waits and timers** in progress. A script that waited five seconds starts over with its next event.
- **What physics keeps for itself**: contacts, joints' stored impulses, sleep. A rigid body's velocity is a
  field of its component and is saved, so a falling body falls on.
- **Sublevels** (level instances) and **levels left earlier** with Load Level: a level entered again is new.
- **Component references** in script variables. References to objects are saved.
- Fields of a **Rust class** that are not `#[property]` and not serialized.
- A value a script wrote into a component of a **streaming** object, once its cell left before the save: the
  running game has lost it too (phase 3 of the streaming plan).
- The place in the component tree of a component **added in play**. It comes back on its object.

And some edges of the load:

- A value `begin_play` changes, which play then set back to exactly the level's value, comes back as
  `begin_play` leaves it: the save cannot tell it from an untouched one.
- What a Rust component spawns in its own `begin_play` is spawned again.
- An object that is new in the level since the save runs its `begin_play`, but what that spawns is dropped.
- Handlers of `LevelLoaded`, `GameBegan` and `BeginPlay` events run after the restore and can change it.
  Check Get Loaded Slot, or use `GameLoaded`.
- A character that was dead when the game was saved starts fresh.
- Renaming the project moves the folder of its packaged saves.

## Compared with shipped engines

| | Unreal (`USaveGame`) | SPUD (Unreal plugin) | Skyrim | Pulsar |
|---|---|---|---|---|
| What the developer writes | Everything: a save class, gather, apply | An interface per class, a flag per property | Nothing | Nothing |
| What is in the file | What they wrote | Marked properties of every participating object | Change forms: a patch per object, with flags for what changed | A patch per object, per field |
| Destroyed and spawned objects | By hand | Yes | Yes | Yes |
| Level changed after the save | By hand | Property by property | The untouched keep the new data | The untouched keep the new data |
| Levels left earlier | By hand | Yes | Yes | Not yet |

Sources: [Unreal](https://dev.epicgames.com/documentation/en-us/unreal-engine/saving-and-loading-your-game-in-unreal-engine),
[SPUD](https://github.com/sinbad/SPUD), [Skyrim's save format](https://en.uesp.net/wiki/Skyrim_Mod:Save_File_Format)
and [change flags](https://en.uesp.net/wiki/Skyrim_Mod:ChangeFlags).

## Tests

- `pulsar_game/src/save/tests.rs`: a level changed in every way a save holds, saved and loaded into another
  run, over many ticks and in Play-in-Editor; that a save holds only what changed; a newer level; roles; a
  class that is not saved; failures.
- `pulsar_game/src/save/tests/streaming.rs`: a level that streams: cells that left and arrived, a game saved far
  from the start, a save made before the level streamed.
- `pulsar_game/src/save/store.rs`: damaged, cut and newer files, slot names, the previous save.
- `plugins/installed/tests/save_game.rs`: a packaged game whose Blueprint saves and loads, with every plugin
  and a falling physics body.
- `cargo test -p pulsar_game --release --lib what_following -- --ignored --nocapture` measures the cost.

## Not done

- Remembering the levels a game left, so that going back finds them as they were.
- What changed inside sublevels.
- A "don't save" tick box per script variable.
- A hook for a plugin whose state is not in its component. No plugin needs one yet: dug voxel terrain is a
  component field and is saved.
