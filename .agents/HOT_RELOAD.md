# Hot reload of a game's Rust code

Build & Run can start a game whose Rust code changes while it runs: save a file in `src/`, and about two
seconds later the running game does the new thing, with every object where it was. It is a switch of the build
configuration ("Hot reload", off by default). A **Shipping** build never has it.

This is about games made by Build & Run. Play in Editor loads and unloads the game's library, which is another
mechanism (`.agents/GAME_CODE_AND_BUILD_PLAN.md`). Changing the engine's own code while the editor runs is a
third one (`.agents/LIVE_EDIT.md`).

## What happens to an edit

| Edit | What happens |
|---|---|
| The body of a function, a new function, an import, a constant no type depends on | **Patched**: the new code is linked as a small library, the game loads it between two ticks and calls the new functions. Nothing in the game's memory is touched |
| A class's fields or attributes, a type, a trait or its implementation, a `static` or `thread_local!`, a macro, a new or removed file, code in `scripts/` | **New start**: the game saves where it is, ends, is built and goes on from that save |
| Code that does not compile | The game goes on with the old code; the errors are in the game's log and the Problems panel |
| Formatting and comments | Nothing |

A new start also happens when a patch turns out to be impossible while it is built: see "What a patch
cannot do". In every case the new code is compiled **before** the running game is touched.

The state a new start keeps is a saved game (`.agents/SAVE_GAMES.md`), with that system's rule for what is
kept: a class's `#[property]` fields and the scene, not its private fields.

## Where the code is

| Crate | Part |
|---|---|
| `pulsar_hot_code` | The table of replaced functions, and `current(function)`: the address to call for a function pointer. The class lifecycle (`pulsar_world_registry`) and component methods called by scripts (`pulsar_script_vm`) go through it. Always compiled in; without a patch it costs one relaxed atomic load a call |
| `pulsar_hot_reload` | The messages between the editor and a game, over `pulsar_game_link` (one JSON value a line, loopback TCP); with the feature `game`, the game's end and the loader (`subsecond::apply_patch`) |
| `pulsar_game`, feature `hot-reload` | `src/hot_reload.rs`: at the start of a tick, load a patch, save, or quit; at the start of the game, go on from a save |
| `hot_patch` | The editor's end. `changes`: patch or new start, from the source (the comparison is the crate `source_changes`). `Program::patch`: building the patch. `Game`: the running game. `Session`: all of it for one game. No UI |
| `ui_build` | `runner/hot_reload.rs`: the switch, the log and notifications, and running the configuration again |
| `pulsar_platforms::entry` | The made entry package has the feature `hot-reload` and a build script with the linker's arguments |
| `tools/hot_reload` | Build & Run with hot reload without the editor, for trying and measuring: `cargo run -p hot_reload -- <project> [--debug] [-- <the game's arguments>]` |

The editor starts the game with `PULSAR_HOT_RELOAD="<address> <token>"`. The game connects and says the token,
so another program on the machine cannot take its place, and where its `main` is in memory. A game started
without the variable, or built without the feature, does nothing.

## How a patch is built

1. **Compile.** `cargo build` with the arguments of the game's own build, and `--package game_code --lib`. The
   other packages of that build are named too, so that every crate keeps its features; nothing is linked.
   When Cargo has to compile any other crate as well (the engine's source changed since the game was built),
   the new code is for another engine than the running one: new start.
   When a file is saved again while Cargo runs, the result is thrown away and the newest source is looked at and
   compiled: Cargo may have compiled a changed type that the decision above did not see.
2. **Take the objects** out of the `.rlib`. Their initialisers (`.init_array`, `.CRT$XCU`) are switched off:
   they would register every class a second time.
3. **Stand-ins.** The patch uses the engine that is in the program already. An object file defines every
   symbol the patch needs as its address in the running process: the address in the program's file, moved by
   where the system loaded it. What the program does not have comes from the shared libraries it links
   (`scenedb_api`, `profiling_api`, `reflection_dylib`, `std`).
4. **Link** with `rustc` as the linker driver, as a `cdylib`.
5. **The table**: for each function of the crate, its old address and its new one, by name. The game loads the
   library and installs the table between two ticks.

The program is linked with `main` exported, with every function kept and, on Windows, with a PDB and without
identical functions folded together, since folded functions share an address (`entry.rs`, `BUILD_SCRIPT`).
`/INCREMENTAL:NO` goes with that: `/OPT:NOREF` with debug information turns MSVC's incremental linking on, which
pads between the parts of a section, and then `linkme` finds its lists duplicated and the game panics at start.

Only calls that go through `pulsar_hot_code::current` reach new code: the class functions and the methods
scripts call. Everything they call is new code calling new code. So `subsecond`'s own `HotFn`, which does
nothing without debug assertions, is not used, and the game's profile stays as it is.

Step 3 is adapted from `dioxus-cli` 0.7.12 (MIT OR Apache-2.0); `stand_ins.rs` says what differs.

## What a patch cannot do

- **Use an engine function that is not in the program.** Generic functions are compiled into the game's crate,
  so this is rare: a function of a crate that the linker had no reason to take. New start.
- **Replace functions the compiler merged.** In an optimised build two functions with the same code can be one.
  When their new versions differ, one address would need two replacements. New start.
- **Reach what the game stored.** A closure or function pointer the game keeps, a `dyn Trait` object and a
  thread that runs keep the old code. A patched body is reached the next time the engine calls the class.
- **Be taken back out.** No library is unloaded, so that nothing can point into a hole. A patch costs its size
  in memory; after 200 the game is started again.

## Measured

2026-12, Linux, 4 cores, a generated project with one class and every plugin, headless (`tools/hot_reload`):

| | Debug | Release |
|---|---|---|
| Save to running, about 47 edits in a row, median | 1.9 s | 1.9 s |
| The same, longest | 2.3 s | 3.2 s |
| Memory of the game after them | +6 MB | +6 MB |
| New start, save to running again | 9 s | 10 s |
| Reading the program's symbols, once a start | 3.4 s | 1.4 s |

2026-12, Windows 11, the same project in release, on a PC that another build kept at 100%, so these are not a
fair measure of speed:

| | Release, PC fully loaded |
|---|---|
| Save to running, 21 edits in a row, median | 21 s |
| The same, longest | 57 s |
| New start, save to running again | 3 min 28 s |
| Reading the program's symbols, once a start | 1.2 s |
| Program / its PDB | 149 MB / 58 MB |

A debug build took 15 edits in a row there, median 52 s; its new start after a changed class was not followed to
the end. In one edit of 47 s there, Cargo took 34 s before it began to compile, with 5 s of processor time. How long an
edit takes on an idle Windows PC is not measured.

Most of a patch is Cargo looking at about 700 crates and compiling the one. The game itself stops for less than
a millisecond.

## Limits

- Windows and Linux on this machine. Not macOS (its loader refuses the stand-ins), not a device.
- One copy of the game: with more in the multiplayer settings it is off for that run, and the log says so.
- `scripts/` crates are not followed.

## Not tried

- The switch in a running editor. The runs above are `tools/hot_reload`, which uses the same `hot_patch` and the
  same generated project; `ui_build`'s own part (the notifications, the Problems panel, running the configuration
  again) is compiled and its plan is tested, and nobody has clicked it yet.
- A game with much code of its own, and one with a window and a GPU.

## On disk

`<target>/pulsar/hot-reload/patches/` holds the patches of the last game and is emptied when the next one
starts (at most 200). `<target>/pulsar/hot-reload/save/` holds one save, replaced each time.
