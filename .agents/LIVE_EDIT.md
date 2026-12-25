# Live edits of the engine

`just live --project-path <project>` builds the editor, starts it, and keeps watching the Rust source of every crate
of this checkout: core, editor, plugins, Helio. Save a file, and the running editor does the new thing, with
its project, camera and selection where they were. Only the edited crate is compiled, and only the functions that
changed are replaced.

It is a developer's tool (`tools/live_edit`). Nothing that patches is in the editor or in a packaged game: the
tool changes the editor's memory from outside, as a debugger does. Shader edits need none of this; the editor
reloads WGSL by itself. A game's own Rust code has its own way (`.agents/HOT_RELOAD.md`).

## What happens to an edit

| Edit | What happens |
|---|---|
| The body of a function or method, a closure, a constant, a new function | **Live**: the tool says how long it took and asks the editor to draw |
| A struct, enum, trait, `impl` of a trait, `static`, macro, a new or removed file | **New start**, with the reason. The editor goes on with the old code |
| Code that does not compile | The compiler's errors. The editor goes on with the old code |
| A function that is generic, `#[inline]` or (optimised builds) short, and that other crates use | **New start**: those crates have a copy |
| Formatting, comments, tests | Nothing |

**Enter** in the terminal of `just live` starts the editor again, for an edit that needs it, with the work
that is open: see "A new start" below.

What stays as it is after a live edit:

- A closure or a future that exists already keeps running the old code. The next one made has the new code. An
  event handler of a panel is made each time the panel draws, so it changes with the next frame.
- Statics and thread locals keep their values.
- What ran at start (registrations, constructors) does not run again.

## The Reload Code button

At the right end of the status bar (`crates/editor/ui_live_edit`, a tool crate registered through
`StatusBarItemRegistration`). It shows how many crates wait, applies them, switches between applying on every
save (the default) and only when asked, and offers the new start. Compile errors are in the Problems panel
(source `Live edits`). Its action, `live_edit::ReloadCode`, has no default shortcut. In an editor `just live` did
not start it is muted in a source build (`DevContext`, which only knows a target folder named `target`) and
absent otherwise.

The tool owns the state, as it outlives the editor. It listens on loopback and hands the editor
`PULSAR_LIVE_EDIT="<address> <token>"`; the messages are `crates/core/live_edit_link`. One connection is taken
for each editor started. Enter and the terminal work as before.

An edit that is held waits while its code is other than what the editor runs: comments, formatting and an edit
that was taken back do not wait. One that needs a new start does not keep the others from going in; the button
offers the new start once nothing else waits, and the menu applies at any time. When the connection ends while
edits are held, nobody could ask for them any more: what waits goes in, and then every save.

A crate is compiled against the others as they were built, so an edit cannot use what another edit added to a
dependency; the errors then say to start again.

Not built: opening an error goes to the file, not the line (the row shows line and column); a Dev menu entry; a
window for a failed build of a new start on Windows.

## A new start

Press Enter in the tool's terminal. The next editor opens the same project with the same tabs, panels and
windows (the layout, `.agents/LAYOUT.md`), and each open level as it was: unsaved changes, camera and selection. The level
files are not written; the levels are still marked as unsaved.

- On Linux the new editor is built while the old one goes on; when it does not build, the old one stays. Windows lets
  nobody replace a running program's files, so there the editor ends first, and starts once the build works.
- The editor refuses, says why and goes on, when another tab (a class, a script, a material) or a settings window
  has unsaved changes, or an unsaved level is being played. Save or stop, then press Enter again.
- Not kept: undo histories, a running game, a shared editing session.

The editor's side is the MCP tool `editor_hand_over` (`ui_core/src/app/hand_over.rs`,
`ui_level_editor/src/core/hand_over.rs`): it writes the levels into a folder and ends the editor. An editor started with
`PULSAR_CONTINUE_FROM` naming that folder goes on with them. The tool uses `target/<profile>/live_edit_work`, which
holds the last two.

## How it works

1. `cargo build` with the arguments in `--build`. The compiled crates are kept as links in
   `target/<profile>/live_edit_build`, so a later build cannot take them away (`snapshot.rs`). The folder is emptied at
   every start; it costs what the edits compile, and the old crates once another build replaced them.
2. Cargo runs once more on the kept copy with the tool in the compiler's place, to write down how each crate is
   compiled. Nothing is compiled by that.
3. On a save, `source_changes` compares the source with what the editor runs, item by item: nothing, code, or
   a new start.
4. The crate is compiled from a copy of its folder, by itself, with the recorded arguments (`compile.rs`).
5. The old and the new library are compared function by function (`library.rs`), and `plan.rs` decides for each
   function: **redirect** (a jump at the start of the old one leads to the new one) or **replace** (the old one
   stays for whoever has it, and its users are brought in again). In an optimised build the compiler gives a function
   that only its own crate calls other arguments than the source says, and not the same in every build. Such a
   function is never redirected, and new code never calls the old one (`Library::agreed`).
6. `link.rs` puts the new functions together for an address near the program or library they are of. What they use is
   taken from the running editor. What the linker had left out of the editor is taken from the crate that has it.
7. `process.rs` writes them into the editor's memory, stops its threads, writes the jumps, and lets it go on.

| | Linux (`elf.rs`, `process/linux.rs`) | Windows (`coff.rs`, `process/windows.rs`) |
|---|---|---|
| Names of functions | The program's own list | Its debug file (`.pdb`) for what crates share; what is private to a crate is found by following references in the program's code |
| A static that is not found | It is not in the program (debug), or the optimiser took it apart and the edit needs a new start (optimised) | It may be, so the edit needs a new start |
| Stopping the threads | `ptrace` | `SuspendThread`, given up after 60 ms and tried again |
| Unwind tables | `__register_frame` | `RtlAddFunctionTable` |

The tool is a workspace of its own: as a member it would load, and hold, libraries the build replaces.
`RUST_LOG=live_edit=debug` prints what is compared, planned and linked.

## Tests

`cargo test` in `tools/live_edit` runs the whole tool on a small program of three crates, in dev and release
(divided into many parts, as the compiler does with a large crate): functions, statics, thread locals, closures, panics through new code, constants, compile errors, a changed struct, and a new start (the small program answers as the editor's tool server does).
`.github/workflows/live-edit.yml` does so on Linux and Windows.

## Measured (2026-12-24)

The real editor, every plugin linked in. From saving a file to the new code running, without the first edit of a crate,
which takes about twice as long:

| Edit | Linux, debug, 4 processors, software rendering | Windows, release, RTX 3060 |
|---|---|---|
| Render pass (`helio-pass-postprocess`) | 1.3 s | 4 s |
| `helio-core` | 8 s | 17 s |
| Editor panel (`ui_level_editor`) | 9 s | 68 s |
| The editor stands still for | 3 to 37 ms | 6 to 10 ms |
| Edits in one session, all applied | 22 | 28 |
| New start, from Enter until the next edit can go in | 2 min (the old editor runs for the first 1.5) | 2 min |

A plugin (`plugins/vendor/physics_plugin`), Windows, release: 17 s, 43 s for the first edit.

Not tried on the real editor: a debug build on Windows.

## Limits

- x86-64 Linux and Windows only.
- Memory of replaced functions is never given back; a patch is some kilobytes.
- A full link-time optimised build has no crates to compare with.
