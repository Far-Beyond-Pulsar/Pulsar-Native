# Saved games

A script calls **Save Game** with a slot name and **Load Game** to go back. Everything that changed since
the level loaded is saved: objects moved, changed, destroyed and spawned, their components' values, and
every script's variables, in the level being played, in the levels shown inside it, and in the levels the
player left. Nothing has to be marked, and nothing has to be written per class.

Code: `crates/core/pulsar_game/src/save/` (the save itself), `tick/saves.rs` and `tick/levels.rs` (when it
runs), `tick/saves/left.rs` (levels left earlier), `scripting/driver/restore.rs` (script variables), `crates/core/pulsar_class/src/save_rule.rs` (what
is kept). A plugin takes no part: components are saved through reflection and serde, like in a level file. One
that keeps state elsewhere brings its components up to date first (`BeforeSaveRegistration`, below).

## Using it

| Node (category Save Game) | Native | What |
|---|---|---|
| Save Game | `save::save(slot)` | Save to a slot, replacing what it held |
| Load Game | `save::load(slot)` | End the level and go back to the saved one |
| Delete Save | `save::delete(slot)` | An empty slot is no error |
| Does Save Exist | `save::exists(slot)` | |
| Get Save Slots | `save::slots()` | The slots in use, the newest first |
| Get Save Level, Time, Play Time | `save::level_of`, `time_of`, `play_time_of` | For a load menu; read from the file's head |
| Forget Level | `save::forget_level(level)` | The level starts over the next time it loads |
| Forget All Levels | `save::forget_levels()` | Every level does: for New Game |
| Get Play Time, Get Loaded Slot | `save::play_time()`, `loaded_slot()` | Of the running game |

Saving and loading take more than a tick, so two events say how they went: `GameSaved { slot, error }` and
`GameLoaded { slot, error }`, with an empty `error` when it worked. A failed load leaves the game running as
it was. A slot name is 1 to 64 letters, digits, spaces, `-` or `_`.

A host written in Rust calls the same on `TickLoop`: `save_game`, `load_game`, `delete_save`, `save_store`,
and `set_save_dir` to keep the saves elsewhere (tests do).

### Levels the player left

**Load Level finds a level as the player left it.** Nothing has to be called for that, and a save holds those
levels too. A level is new again when

- the game forgets it: **Forget Level** (by name), or **Forget All Levels**. **A New Game button calls Forget
  All Levels before its Load Level**, or the first level is as the last game left it;
- it is loaded while it is being played: that restarts it, from its file;
- the session ends without a save. Loading a save replaces what the session remembered with what the save
  holds.

The level is remembered without what is the player's: the **player controller and character**, what is under
them, and what their scripts spawn as they begin. Those go with the player, and are new in the next level, at
its start, as always. So an object of the level that the player carries (one under the character) is gone when
they come back. What the player has from one level to the next belongs in the game instance. The **game mode
and game state** are the level's: their variables are as they were left.

### Players on other machines

The server's save holds every player, those who left too. A player who comes back, in the same run or after a
load, finds their controller and character with what it carries, where they were, and the variables of its
scripts. They are known by their identity (`MULTIPLAYER_GAME.md`, "Who a player is"), and nobody else gets it.

- **On Player Joined** also comes for a player who returned. Ask **Has Played Before** before giving them what
  everyone starts with.
- Loading an old save takes the players back with it.
- A player's record is the level's. In another level they are new, like the player of a game without a network.
- An object that a player owns but does not carry stays in the level when they leave, and becomes the server's.
- What a script takes from the character as it goes (**On Unpossessed**, **End Play**) stays in the level and is
  not in the record.

### What is kept, and how to change it

`pulsar_class::save_rule::SAVED_BY_DEFAULT` is the rule, in one place. It is `true`: what changed is saved.
Set to `false`, only what opts in is saved.

A **Save Game component** (`SaveGameComponent { saved }`) on an object or in a class says otherwise for that
object and everything under it. The nearest one decides. It starts as the opposite of the default, so adding
it is enough to change the answer.

Never saved: objects marked `Transient`, those of a level instance made in play without a file, and the game
instance's own objects. The variables of the game instance and of global scripts are saved.

## Design

**The rules' state is saved too**: the checkpoint (`game::set_spawn_point`), the match clock and the
match result (`GAMEPLAY_FRAMEWORK.md`). Added 2026-12-25, not yet verified by a run.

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

### State that is not in a component

A plugin with a simulation of its own registers a `BeforeSaveRegistration` (`engine_backend::scene::game_hooks`,
beside `LevelEndRegistration`). It runs on the tick right before a capture: for a save, for a level that is left,
and for each cut of a kept world. The plugin writes its state into components, on its own objects if need be
(with a StableId, and not `Transient`), and reads it from them when its components begin play. It should write
only what changed since the last time, for a kept world asks every few seconds, and copy and not encode, for the
components are encoded on the worker. Not called in a zone of several (`MULTIPLAYER_GAME.md`, "One world on several servers"): objects
go from one server to another there, and what a simulation knows of its whole world is no such object.

`pulsar.fluids` is the one there is (`plugins/vendor/fluids/component/src/kept.rs`): 11 us on the tick for each
16 m square of moving water.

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

### Sublevels

An object of a level shown by a `SubLevelDisplayComponent` is saved like the level's own. Its id is the
display's object id and its own (`door/lamp`), and the sublevel's file, put under the display's object, is what
it is compared with (`save/sublevels.rs`, `PreparedLevelFile::append_shown`). The save names the sublevels it
speaks of (`SaveData::sublevels`, display to level): a load reads those with the level and has them in the world
before the saved values are written and before gameplay starts. The others come in as in a new game.

In a game the tick brings sublevels in and out, and the renderer does not (`sublevel_display::set_game_paced`):
otherwise one could come in while a level is half loaded, or in the middle of a tick. Like the cells of a
streaming level, what comes and goes is told apart from what play did.

What a display no longer shows is gone from the world with its changes, and is as in its file when it is shown
again.

### Levels left earlier

When a loaded level is about to replace the one being played (`TickLoop::leave_for`), the old one is captured
as for a save, without the player's objects (`scripting/driver/player.rs`), the game instance's and the global
scripts'. The save worker compares it with its file, and the result, a `SaveData`, stays in memory. Loading that
level again is loading a saved game, from memory: the same patch, the same restore, but no `GameLoaded`, and
the level is entered where it starts. A save writes the levels left before it into `SaveData::left`.

The cost on the tick is a save's, at the moment of the switch. In memory a level left costs what differs from its
file.

### Players who left

`scripting/driver/returning.rs`. When a player leaves, their objects are captured whole and compared with their
classes only (`encode_player`): no level brings them back. The record is a `SaveData` in memory, and a save has it
in `SaveData::players`, with those of the players who are there. When they join again the objects are put into the
running level under the ids they had, and the variables are put back around `begin_play` as for a loaded level.

**A thing is in one place.** An object of the level that a player carries is gone from the level in a save, and in
the player's record. When they come back and put it down, it is an object of play with the id it had, and it stands
for the level's own one from then on. Object ids are never given twice (`SaveData::spawn_serial`), so an absent
player's objects cannot meet another's.

### A server that keeps its world

`TickLoop::keep_world` (`tick/saves/keep.rs`), what `--world` of a dedicated server calls. It is a saved game that is
always up to date: the same capture, comparison and restore, but kept in a store of keys and values
(`crates/core/pulsar_world_store`), one per object, player and script, so a save writes what changed.

1. **The tick** makes a cut every few seconds, when a script saves, and at the end. It clones only what was written
   since the last cut (`save/news.rs`, fed by the same journals). A cut is whole when it cannot know what changed: the
   first one of a level, after a journal ran over, and when a sublevel came or went.
2. **The store's thread** (`save/keep.rs`) has a copy of everything captured so far, brings it up to date, compares
   the objects that changed with the level file, and writes the difference in one transaction. A value that is the
   same as before is not written. One cut is on its way at a time, so a slow store gets fewer and larger ones.
3. **A cut that could not be written** stays, and goes with the next one.

An incremental cut must say what a whole one would. `save/tests/news.rs` does random things to a world and compares
the two after each; `PULSAR_NEWS_ROUNDS=500` is about 12,500 comparisons. Run it after any change to `capture.rs`,
`news.rs`, `encode.rs` or `track.rs`: every mistake it found took several rare events in a row.

Keys: `session`, `level/<n>/about`, `level/<n>/object/<id>`, `.../gone/<id>`, `.../script/<id>`, `.../sublevel/<id>`,
and `player/<n>/<identity>`. A server of one zone (`MULTIPLAYER_GAME.md`, "One world on several servers") also has `zone/...`: what is on
its way to the other zones, how far it is with each, and who and what is gone (`save/keep.rs`). A level that starts over gets a new number. A world of a newer format is refused and left
alone.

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
`player.key` beside them is who the player is to servers (`MULTIPLAYER_GAME.md`, "Who a player is").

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
- An object of the level that is not replicated and that a returning player brings back is on the server, and not
  on the machines of the players.
- **Script waits and timers** in progress. A script that waited five seconds starts over with its next event.
- **What physics keeps for itself**: contacts, joints' stored impulses, sleep. A rigid body's velocity is a
  field of its component and is saved, so a falling body falls on.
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
- A sublevel whose file is missing when a save needs it fails that save, and a load goes on without it. A level
  whose file cannot be read when it is left starts over.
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
| Levels left earlier | By hand | Yes | Yes | Yes, until the game forgets them |

Sources: [Unreal](https://dev.epicgames.com/documentation/en-us/unreal-engine/saving-and-loading-your-game-in-unreal-engine),
[SPUD](https://github.com/sinbad/SPUD), [Skyrim's save format](https://en.uesp.net/wiki/Skyrim_Mod:Save_File_Format)
and [change flags](https://en.uesp.net/wiki/Skyrim_Mod:ChangeFlags).

## Tests

- `pulsar_game/src/save/tests.rs`: a level changed in every way a save holds, saved and loaded into another
  run, over many ticks and in Play-in-Editor; that a save holds only what changed; a newer level; roles; a
  class that is not saved; failures.
- `pulsar_game/src/save/tests/streaming.rs`: a level that streams: cells that left and arrived, a game saved far
  from the start, a save made before the level streamed.
- `pulsar_game/src/save/tests/left.rs`: levels left and entered again, in the same run and from a save; restart
  and forget; what goes with the player.
- `pulsar_game/src/save/tests/players.rs`: players who leave and come back, in the same run, from a save made with
  them there or not, and in a level left meanwhile; a save in every tick of their return; that nothing is lost, there
  twice, or somebody else's.
- `pulsar_game/src/save/tests/keep.rs`: a server that keeps its world: goes on, writes only what is new, players who
  are away, levels left, failures of the store, a damaged or newer world.
- `pulsar_game/src/save/tests/news.rs`: that a cut of what changed says the same as a whole one, after random events.
- `pulsar_game/src/save/tests/killed.rs`: a server killed at random moments while its players trade.
  `PULSAR_KILLS=1000`, and `PULSAR_TEST_POSTGRES` with the feature `postgres` for a database too.
- `pulsar_game/src/save/tests/served.rs`: the server program with `--world`, started twice.
- `cargo test -p pulsar_world_store --features postgres` with `PULSAR_TEST_POSTGRES`: the stores themselves.
- `pulsar_game/src/save/tests/sublevels.rs`: nested sublevels, two displays of one level, sublevels that arrive
  while playing, hidden and shown again, an old file, a missing one.
- `pulsar_game/src/save/store.rs`: damaged, cut and newer files, slot names, the previous save.
- `plugins/installed/tests/save_game.rs`: a packaged game whose Blueprint saves and loads, with every plugin
  and a falling physics body; and one that leaves a level and comes back to its sublevel, from a save too.
- `plugins/installed/tests/fluids_saved.rs`: a flood on its way, whose state is not in a component: saved and
  loaded, in a level that was left, and in a kept world.
- `cargo test -p pulsar_game --release --lib what_following -- --ignored --nocapture` measures the cost, and
  `what_a_cut_costs` that of a kept world.

## Not done

- Saves of a multiplayer client's game.
- A "don't save" tick box per script variable.
- State that is not in a component, on servers of several zones.
