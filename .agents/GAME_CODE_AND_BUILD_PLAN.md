Status: in progress (as of 2026-12-20) - phases 1 and 2 built, the core of phase 3; phases 0, 4, 5 and 6 are not. See "As built"

# Game code and one build pipeline: plan

The goal: a user writes Rust (or any registered language) in the project's `src/`
folder and presses Play or Build. They never edit a file the engine generates.
One build pipeline serves Play, Build & Run, `pulsar package` and CI.

This builds on `.agents/PROJECT_GENERATION_PLAN.md` (generation; its P1 crate
`pulsar_project`) and `.agents/QUICK_BUILD_PLAN.md` (reusing builds). It changes
one thing in the former: user Rust lives in `src/`, not only in `scripts/<crate>/`.

## 1. Where this started

- Three conventions for user Rust: `scripts/<crate>/` (the user writes
  `register_scripts`), `native/<crate>/` (separately built DLLs adding script
  natives) and Blueprint classes compiled to Rust.
- `src/` belonged to the generator (`lib.rs`, `engine_main.rs`, `plugins.rs`,
  `classes/mod.rs`), guarded by marker comments.
- Native actors were found by searching `.rs` text for
  `register_native_actor::<T>`.
- Three build sequences: `ui_build/src/runner`, `ui_level_editor`'s `pie.rs` and
  `pulsar_package`.
- Two generators: `core_project_builder.rs` (used) and `pulsar_project` (unused).
- TypeScript already compiles to bytecode through the same `ScriptLanguage`
  contract as Blueprints.

## 2. What the user sees

```
<project>/
  Pulsar.toml              name, plugins, [rust] settings and dependencies
  src/                     all user code; nothing generated here
    door.rs                -> crate::door    (classes, components, anything)
    ai/mod.rs              -> crate::ai      (normal Rust modules below it)
    classes/Lamp/class.ts  script classes, as before
  scripts/<crate>/         optional: extra crates
  .pulsar/build/           everything generated (not committed)
  Cargo.toml, Cargo.lock   generated at the root so rust-analyzer works
```

Module rule: each `.rs` file directly in `src/`, and each folder with a
`mod.rs`, becomes a module of the game-code crate (the generated root names them
with `#[path]`). Below that, ordinary Rust rules.

### 2.1 Classes in Rust

A Rust class is the same thing as a Blueprint or TypeScript class: listed,
placed, overridden per instance, spawned and called the same way. Macros declare
it; the user writes no registration code.

| Macro | For |
|---|---|
| `#[pulsar::class]` | a placeable, spawnable object: components, properties, state |
| `#[pulsar::methods]` | lifecycle and event handlers, callables, events |
| `#[pulsar::implements]` | traits, so a class can fill a role |
| `#[pulsar::component]` | a new component in game code |
| `#[pulsar::script_native]` | a free function callable from scripts |

A class is composed of components and traits; there is no inheritance.

The engine treats `src/` as one more plugin and generates its root, so game code
registers through the same path as a plugin (`ClassSpec`, `ActorTable`, trait
implementations).

What the engine has to gain:

- `ClassRegistry` maps a class id to a folder. It must also take classes that come
  from code.
- The editor cannot read a class out of Rust source. After each build the class
  descriptions are exported as data, in both linking modes. While the code does
  not compile, the last good export stays.
- Levels store class ids, so ids survive a rename: a committed ledger keeps them,
  and `#[class(renamed_from = "..")]` moves one.
- A placed Rust class carries the same `ClassInstance` component as a script
  class. Its lifecycle calls the Rust object instead of a module. The same binding
  serves Blueprint classes set to compile to Rust.
- `register_native_actor`, `register_scripts`, the source-text scan and
  `Pulsar/level.json` prefabs are removed.

## 3. One pipeline

One GPUI-free owner of the order of a build. Every caller asks for a profile and a
target and gets diagnostics and artifacts; no caller orders steps itself.

| Stage | Does |
|---|---|
| 1 Discover | walk `src/` once; group files by `LanguageRegistry` |
| 2 Scripts | each bytecode language compiles its sources to modules |
| 3 Native sources | each native language turns its files into a `NativeUnit` |
| 4 Generate | `pulsar_project::sync` writes `.pulsar/build/` |
| 5 Cargo | only when the native inputs changed |
| 6 Verify | link every module against the natives of the binary that will run it |
| 7 Cook, pack, package, run | as before |

The `Language` registration gains `native`, beside `compiler`. The Rust plugin
owns how user Rust becomes a crate; the kernel writes what it is handed.

## 4. Linking: built in, or a reloadable library

The user's code is always the same crate. Only the wrapper differs.

- **Built in.** The game crate depends on it. All platforms.
- **Reloadable.** A generated `cdylib` wrapper, loaded by the running editor or
  game, so Play builds only the user's code.

`rust.linking = "reloadable" | "built_in"` applies to Play and development builds;
reloadable is the default only if phase 0 passes. Shipping builds are always
built in: whole-program optimization, one executable, no library boundary to keep
compatible, and mobile platforms restrict loading code.

Risks: each DLL has its own copy of the statics of what it links statically
(`.agents/BUILD_LESSONS.md`), so the library must load through the DLL plugin
mechanism (shared frameworks, `_plugin_attach_*`); toolchain or crate-hash
mismatch must be detected and refused; libraries are never unloaded; a changed
component layout needs Play restarted.

A game started with Build & Run changes its code while it runs without a library
of the user's code: `.agents/HOT_RELOAD.md`.

## 5. Phases

| Phase | Work | Gate |
|---|---|---|
| 0 Spike | a gameplay DLL that registers a class and a native, mutates the World, reloads; time edit-to-Play | works on Windows and is clearly faster, else drop reloadable mode |
| 1 One generator | generation plan P2 with its blockers (its issues 1-4, 9); delete `core_project_builder.rs` | `generated_project_compiles` on the new path |
| 2 Code in `src/` | `NativeLanguage`, the Rust plugin's unit, generated root, dependencies; migrate old projects | a project with only user files plays and packages |
| 3 Class API | macros, classes from code, exported descriptions, id ledger, `ClassInstance` binding | a Rust `Door` is placed, overridden, saved, renamed, called from a Blueprint |
| 4 One pipeline | Build, Play, package, MCP and CI share it | same diagnostics from all callers |
| 5 Reloadable mode | from the spike; `rust.linking`; delete `native/` | edit, Play, change seen; shipping unchanged |
| 6 Close gaps | Rust-target Blueprint classes bound, their trait declarations, docs | conformance and drift tests |

## 6. Decisions

Confirmed by the user on 2026-12-20:

1. User code lives in `src/`; `scripts/<crate>/` stays as an optional extra.
2. Rust classes are registered by macros; a new class API is part of this work.
3. Shipping builds are built in, whatever `rust.linking` says.
4. Reloadable is the default if phase 0 passes its gate.
5. `Cargo.toml` and `Cargo.lock` stay generated at the project root.

Then, with the user away, told to implement everything. Defaults chosen while
away are listed under "To review".

## 7. To review

Choices made while the user was away, and what they cost:

1. **Reloadable linking is not built, and no `rust.linking` setting exists.** The
   phase 0 spike was not run. By reading the build (not measured): a gameplay DLL
   loaded into the running editor must share the editor's framework DLLs, which
   needs identical crate hashes, and a game compiled from the SDK mirror in the
   project's own workspace hashes differently. It needs either the plugin
   loader's import rewriting or a C ABI between game code and engine. Play
   rebuilds the whole Play library after a code change.
2. **No starter gameplay.** The old builder scaffolded a `scripts/` crate with a
   spinning cube. Nothing is scaffolded now.
3. **The editor learns Rust classes when the game first runs** (Play or Run), not
   after a Build alone. A packaged game does not depend on it: the program lists
   its own classes.
4. **Rust classes use `end_play` only while their object lives**: it is not
   called for a despawned object.
5. **Android `[package.metadata.android]`** could be written in the project's
   `Cargo.toml`, which is now generated. There is no replacement.
6. **Migration moves files.** On first sync, files the old builder generated go
   to `.pulsar/trash/old-build/`, and its scripts crate's absolute
   `pulsar_game` path becomes `{ workspace = true }`.
7. **`Plugin_Rust` and `Plugin_Platform_Android` are submodules** with changes;
   each needs its own commit and PR, merged before the engine's re-pin.
8. The `Template-Blank` repository still commits files of the old layout. They
   are migrated on first sync; the template should be cleaned.

9. **A generated project must not build into the engine's target directory.**
   It compiles the engine from the mirror, and the shared libraries have the
   same names, so each overwrites the other's. Play and the end-to-end tests
   set their own. Build & Run and `pulsar package` still honour
   `CARGO_TARGET_DIR`; an editor started with it pointing at the engine's
   target would damage the engine build.

## 8. As built

One generator. `pulsar_project::sync` is what Build & Run, Play, `pulsar
package` and platform entry packages build from; `core_project_builder.rs`,
`native_scripts.rs`, `git_pins.rs` and `engine_backend/build.rs` are deleted.

```
.pulsar/sdk/           mirror of the engine SDK
.pulsar/build/code/    package game_code: src/ (only when it has sources)
.pulsar/build/game/    the game: library (setup) and executable
.pulsar/build/play/    the Play-In-Editor library
.pulsar/build/classes/ class folders written from Rust classes at run
Cargo.toml             virtual workspace; default member: game
```

- **User code**: a language registers `pulsar_language::native::NativeLanguage`
  (the Rust plugin: `plugins/vendor/rust/src/native.rs`). `Pulsar.toml`
  `[rust.dependencies]` adds crates.
- **Classes**: `#[pulsar_game::class]` (`#[pulsar::class]` in game code) is a
  component, its lifecycle (`pulsar_game::Class`) and a class definition
  (`pulsar_class::code`); `#[pulsar::methods]` makes methods callable from
  scripts. The id comes from the name, or from `renamed_from` to keep it. There
  is no separate id ledger. `#[pulsar::implements]`, `component` and
  `script_native` aliases are not added.
- **Components**: `requires(SomeComponent)` takes the type; definitions store
  its name. The generated `crate::plugins` re-exports each enabled plugin's
  component crate (`plugins/vendor/<kind>/component`), which exports its
  components at its root; a plugin of one crate that provides classes (physics,
  input) is its own component crate.
- **Generated files** are not the user's (`pulsar_project::generated`): the
  file drawer hides them and `src/` compilation skips them.
- **Tutorial**: `docs/rust-game-code.md`; its code is compiled by the Rust
  plugin's `game_code` test.
- **Platform entry packages** depend on the game library instead of rewriting the
  project's manifest.
- **Problems** found while generating are warnings in the build's log.
- **Project natives at packaging**: the packager does not link `src/` or
  `scripts/`. When scripts do not compile against the engine alone and the
  project has code, `pulsar_package` builds the game for this machine, runs it
  with `--export-natives <file>` (`pulsar_script_vm::NativeManifest`, written
  to `target/pulsar/natives.json`) and compiles again, declaring what the game
  lists as stubs that link and cannot be called. A name in neither still fails.
  Play in the editor's process still compiles against the editor's natives, and
  component events declared only by the project's code are not listed.

Not built: phase 0 and 5 (reloadable linking; `native/` stays), phase 4 (the
three callers share generation, not one owner of the whole order), phase 6
(Blueprint classes compiled to Rust are generated but not bound at run).

Not verified: the editor was not run, so Build & Run, Play and Package from the
UI are untried. Android, Quest, iOS and web entry packages were not built.
`just arch` was not run (no python here).
