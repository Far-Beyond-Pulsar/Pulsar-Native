Status: in progress (as of 2026-11-20) - pack step and pak set built (pulsar_content::pak); quick build and PIE states not verified

# Quick build and Play-In-Editor availability: plan

**Status: Phase 0 — design. No code changes.** Depends on the project
generation rewrite (`.agents/PROJECT_GENERATION_PLAN.md`): the generated
workspace, `.pulsar/build/`, and `pulsar_project::sync`.

The goal: when only data changed (Blueprints, levels, assets), Play and Build
& Run are near-instant and reuse the native binary already built; when native
code changed, the engine knows it for certain and rebuilds with Cargo. Never a
stale binary running new data it can't run, never a needless rebuild.

---

## 0. Findings

1. **Scripts and assets are already data.** A packaged game reads classes
   (compiled modules), levels and assets from `Content/` next to its
   executable (`pulsar_content::ContentRoot::discover`, pak or loose files);
   nothing of a Blueprint is compiled into the exe (unless its compile target
   is Rust, see 2.2). So "putting new bytecode into the old exe" needs **no
   change to the exe's bytes**: write a new `Content/` beside the cached exe.
   Binary patching would break code signing, debug symbols and AV heuristics,
   and gains nothing.
2. **Today's staleness check is a guess.** PIE's fast path
   (`ui_level_editor/src/ui/panel/pie.rs:392`, `any_source_newer`) compares
   the mtime of every `.rs`/`.toml` under the project to the dylib's. It
   misses inputs that are not `.rs`/`.toml` (`include_str!`/`include_bytes!`
   targets, build-script inputs, `Cargo.lock`, `.cargo/config.toml`,
   `RUSTFLAGS`, the toolchain, the engine itself), trips on content `.toml`
   files that are not build inputs (`input/*.toml`, physics configs), and
   mtimes lie (checkout, copy, clock skew). The dylib path is guessed from the
   crate name (`PieHost::output_dylib_path`), the crate name read by scanning
   lines (`read_crate_name`).
3. **Bytecode links against natives.** A module's `imports` (name +
   signature, `pulsar_script_vm::Import`) must exist in the binary that runs
   it. A binary built with a plugin disabled has none of its natives or
   components. Today nothing checks that a module fits the binary before it
   runs; a mismatch surfaces as a link error at play time.
4. **Packaging always rebuilds.** `pulsar package` cooks content then always
   runs `cargo build --release` (`pulsar_package/src/lib.rs:405`); Build & Run
   uses `cargo run` and reads the project's loose files, so Build & Run never
   exercises cooked content.

---

## 1. Concepts

| | What | Owner |
|---|---|---|
| **Native fingerprint** | A hash of everything that determines the native binary: the Cargo inputs of the generated workspace, the toolchain, build flags, the engine SDK. Equal fingerprint ⇒ an identical build. | `pulsar_project::native` (new) |
| **Build stamp** | A record beside each built artifact: its fingerprint, its own hash, and what it can run (natives, components, versions). Written only after a successful build; read before any reuse. | `pulsar_project::stamp` (new) |
| **Compatibility** | Data (modules, cooked levels) fits a stamp: every import exists with its signature, formats are supported, the component classes it places are registered. | `pulsar_project::stamp` |
| **Quick build** | Stamp valid and fingerprint equal ⇒ reuse the binary, compile scripts, re-cook and repack only changed content. Otherwise the fallback: Cargo rebuild, new stamp. | `ui_build` runner, `pulsar_package` |
| **PIE availability** | The same check against the PIE library's stamp. | `ui_level_editor` PIE panel |

---

## 2. The native fingerprint

### 2.1 Inputs: defined by Cargo, not by file extensions

Scanning the project for `.rs`/`.toml` is both too much (content `.toml`) and
too little (`include_bytes!` targets, `Cargo.lock`). The inputs are defined by
the build itself:

1. **The workspace's package directories.** The generated root `Cargo.toml`
   names the members (`.pulsar/build/game`, `scripts/*`) and the SDK mirror's
   packages; only files inside those directories can be Cargo inputs. Within
   them, the same exclusions as the SDK mirror (`target/`, dot-directories,
   nested packages counted on their own). Content anywhere else in the
   project (levels, assets, `input/*.toml`, `Pulsar/`, `.pulsar/` settings)
   is never native input, whatever its extension.
2. **Exact file set from the last build.** After each successful build, the
   stamp records the files Cargo's dep-info (`target/<profile>/<bin>.d`, and
   each local crate's `deps/*.d`) lists: every source rustc read, including
   `include_str!`/`include_bytes!` targets and `#[path]` modules. Those are
   hashed by content.
3. **New files a build would pick up.** Within the package directories, every
   `*.rs` and every manifest not in the dep-info set (a new module, a new
   scripts crate) is a change. A new file of another type only matters once
   referenced from a `.rs`, which changes that `.rs`.
4. **Build scripts.** A local package with a `build.rs` re-runs per its
   `cargo:rerun-if-changed`/`rerun-if-env-changed` lines; Cargo records them in
   `target/<profile>/build/<pkg>-*/output`. Those paths and env values join
   the fingerprint. A build script without `rerun-if` lines re-runs on any
   change in its package, already covered by 1.
5. **Workspace-level files:** root `Cargo.toml`, `Cargo.lock`,
   `rust-toolchain(.toml)`, `.cargo/config(.toml)` in the project and its
   ancestors (Cargo reads those), `Pulsar.toml` (it decides the plugin set;
   also covered through the generated manifests).
6. **Environment and toolchain:** `rustc -vV` (version, host, LLVM), the target
   triple, the profile, and the build environment Cargo reads (`RUSTFLAGS`,
   `CARGO_ENCODED_RUSTFLAGS`, `RUSTC_WRAPPER`, `CARGO_PROFILE_*`,
   `CARGO_BUILD_*`, `CC`/`CXX`/`AR`, `*_LINKER`).
7. **The engine:** the SDK index fingerprint and the mirror record
   (`.pulsar/sdk/sdk.json` per-file stamps), which already change whenever an
   engine file a game links changes.

Classes whose compile target is Rust are generated into `.pulsar/build/game`
(project generation plan, 2.6), so they are native input by 1: switching a
class to Rust, or editing one that is, needs a rebuild. Script-target classes
never touch the fingerprint.

### 2.2 Computing it cheaply

A per-file cache in `.pulsar/build/native-files.json`: path → (size, mtime ns,
content hash). A file whose size and mtime match its entry reuses the hash;
any other is read and hashed (BLAKE3). The fingerprint is a hash over the
sorted `(path, content hash)` list plus the non-file inputs. mtimes only decide
*whether to re-hash*, never *whether something changed*, so a touched but
unchanged file costs a hash, not a rebuild, and a changed file with an old
mtime is still caught when its size differs; with equal size and mtime (rare)
a periodic full re-hash and `force` cover it.

### 2.3 Not hashed, on purpose

- `target/` and `.pulsar/build/stage/` (outputs).
- `.pulsar/` settings, layout, keybindings, caches; `Pulsar/` runtime settings
  (data, read at run time).
- Anything outside the package directories (content).

---

## 3. The build stamp

Written next to each artifact after a successful build, as
`<artifact>.pulsar-build.json` (`target/<triple>/<profile>/star_fall.exe.pulsar-build.json`,
and the same for the PIE library):

```json
{
  "format": 1,
  "artifact": { "file": "star_fall.exe", "sha256": "…", "size": 123 },
  "native_fingerprint": "…",
  "profile": "release", "target": "x86_64-pc-windows-msvc",
  "engine": { "sdk_fingerprint": "…", "version": "…" },
  "abi": { "pie": 5, "script_module_format": [1, 5] },
  "plugins": ["pulsar.lights", "pulsar.meshes", "…"],
  "natives": { "Transform::set_rotation_degrees": "<signature hash>", "…": "…" },
  "components": ["StaticMeshComponent", "…"],
  "events": { "…": "<signature hash>" }
}
```

**The binary describes itself.** The natives, components, events and
versions are not predicted from source: after the build, the runner starts
the built game with `--pulsar-describe` (a `pulsar_game::standalone` flag: no
window, no content, prints the description and exits; the PIE library gets
the same as a `pulsar_pie_describe` export). What the stamp says the binary
can run is what that binary reports.

**A stamp is trusted only when** the artifact's hash matches (a binary
replaced by hand, or by a build the editor did not run, is not reused),
`format` is known, and `native_fingerprint` equals the current one.

---

## 4. Quick build (Build & Run, Package)

```
sync project ─▶ native fingerprint ─▶ stamp valid & equal? ──no──▶ cargo build ─▶ describe ─▶ write stamp ─┐
                                          │yes                                                              │
                                          ▼                                                                 ▼
                              compile scripts ─▶ check compatibility ─no──▶ (fallback: cargo build) ──────────┤
                                          │yes                                                              │
                                          ▼                                                                 │
                              cook changed content ─▶ repack ─▶ stage ─▶ run / copy out ◀───────────────────┘
```

- **Compile scripts** headlessly (what `pulsar package` does in `compile`).
  Errors stop the build, as today.
- **Compatibility** (`stamp::check`): every module's imports exist in the
  stamp with equal signature hashes; module format within the stamp's range;
  every component class placed by a cooked level or prefab is registered;
  every engine event a module subscribes to exists. A failure names the
  module, the missing native and the plugin that provides it, then falls back
  to a rebuild (a plugin enabled since the build) rather than shipping data
  that can't run.
- **Incremental cook — built for files that ship as authored** (as built,
  below). Not built: a cook cache of what handlers make, keyed by (source
  hash, cooker version, profile, target, the engine's cook-format version),
  and class modules re-encoded only when their `module.json` changed.
- **Repack — built (the pack step, below).** The pak set is updated in place:
  unchanged entries keep their blocks, changed ones go to a new container, the
  table of contents is swapped atomically. A running copy of the game holds
  the containers open on Windows: Build & Run stops the running game first
  (it already owns its process).
- **Where content goes — built.** `Content/` beside the binary in Cargo's own
  output folder (`<target>[/<triple>]/<debug|release>/Content`), so `cargo
  run` and the built executable both find it (`ContentRoot::discover`
  prefers cooked content next to the executable). This replaces the staging
  directory first proposed: the binary is not copied anywhere. `pulsar
  package` writes the same pak set into `<out>/Content`.
- **Fallback** is the existing Cargo build, after which the describe step
  writes the stamp, then the same cook/repack/stage. The build dashboard shows
  which path ran and why ("Native code changed: scripts/gameplay/src/lib.rs",
  "Plugin pulsar.voxel enabled since the last build").

---

## 5. Play-In-Editor

PIE loads the game library into the editor and reads the project's loose
content; scripts already reload in place (#833). Availability follows the
library's stamp:

| State | When | Play |
|---|---|---|
| **Ready** | Stamp valid, fingerprint equal, scripts compatible | Starts at once; a running session reloads changed classes in place |
| **Needs build** | Fingerprint differs, no stamp, or scripts incompatible | Builds the library (dashboard), then plays — or is disabled, see Q1 |
| **Blocked** | The last build of this fingerprint failed | Disabled, with the failure; re-enabled when the fingerprint changes |

The toolbar shows the state and the reason, updated by the project watcher
(the fingerprint is recomputed on change, debounced), so the user knows before
pressing Play whether it will be instant.

Native hot reload of a running PIE session (swapping the library while the
world keeps running, `reload` in `pie.rs`) stays as it is, but only when the
fingerprint changed and the new library's stamp is compatible with the live
session's modules.

---

## 6. What gets deleted

- `pie.rs` `any_source_newer`, `read_crate_name`, `same_artifact`'s mtime
  comparison; `PieHost::output_dylib_path` (artifact paths come from Cargo's
  `compiler-artifact` messages, recorded in the stamp).
- `pulsar_package`'s unconditional build step (replaced by quick build with
  the fallback).
- Build & Run's `cargo run` (replaced by build-if-needed + run the staged
  binary).

---

## 7. Decisions (need the user)

- **Q1. Play when native code changed:** build then play automatically (one
  click, the dashboard opens), or disable Play until the user builds?
  *Proposed:* build then play, with the reason on the button ("Rust changed
  — Play will rebuild"), since a disabled button with a reason is one more
  step for the same outcome.
- **Q2. Staging location:** `.pulsar/build/stage/` (proposed: generator-owned,
  gitignored, next to the game crate) or under `target/`.

---

## 8. Phases

- **Q1-P1 — `pulsar_project::native`:** input discovery (package dirs,
  dep-info, build-script outputs, workspace files, env, SDK), the hash cache,
  `NativeFingerprint` with a diff ("what changed") for the UI. Tests: a content
  `.toml` change does not change it; `.rs`, `include_bytes!` target, new
  module file, `Cargo.lock`, `RUSTFLAGS`, toolchain and SDK changes do; a
  touched-but-same file costs a hash and no change.
- **Q1-P2 — describe + stamp:** `--pulsar-describe` and `pulsar_pie_describe`,
  the stamp writer and reader, `stamp::check`. Tests: a stamp of a replaced
  artifact is refused; a module importing a native the binary lacks is
  refused with the plugin named.
- **Q1-P3 — incremental cook + staging:** the cook cache, pak rewrite, the
  stage directory; `pulsar package` on top of it.
- **Q1-P4 — runner and PIE:** Build & Run and Package through quick build with
  the fallback; PIE states on the toolbar; the dashboard showing the path and
  reason. Delete section 6's code.
- **Q1-P5 — verification:** an end-to-end test: build once, edit a Blueprint
  ⇒ quick path (no Cargo process started), edit a `.rs` ⇒ Cargo, enable a
  plugin ⇒ Cargo; timings recorded in the "As built" notes.

## As built: the pack step and the pak set (part of Q1-P3)

- **Format** (`pulsar_content::pak`): `Content/game.toc` plus containers
  `game_NNNN.pak` of about 256 MiB each (an entry never spans two; one
  larger than the limit has its own). Entries are cut into 128 KiB blocks,
  each zstd-compressed (level 3 dev, 15 shipping; stored raw when that is not
  smaller) and ChaCha20-encrypted with its own keystream (stream = container
  and offset), so any block decodes alone. Paths live only inside the
  encrypted, compressed table of contents; container names say nothing.
  Every entry carries its XXH3-128 and every read checks it; a wrong key is
  told apart from corruption by a key check in the header.
- **Updating:** `write_pak_set` reuses every entry whose hash is unchanged;
  changed and new entries go to new containers numbered after every existing
  one; the table of contents is replaced by one rename; only then are
  containers nothing references deleted. When dead bytes would pass 35% of
  the set (0% for shipping) the set is rewritten whole. Interrupted or
  cancelled writes leave the previous set working.
- **Key:** one per project, `.pulsar/content.key`, made on first use. The
  generated `main.rs` compiles it in and installs it
  (`pulsar_game::standalone::install_content_key`) before content is found;
  `ContentRoot::packaged` refuses a pak set without it.
- **Build step:** `BuildSteps::pack_content` (on by default, shown in the
  configurator), `Step::PackContent` before each platform's build. The runner
  calls the host's `pulsar_content::ContentPacker` (registered by
  `pulsar_package`, linked by the editor binary): cook, then pack, logged
  under the `pack` target in the build's task, so it shows in the build
  dashboard. `pulsar package` uses the same cook and writer.
- Removed: the single-file `game.pak` writer and reader (a leftover
  `game.pak` is deleted by the next pack), and the asset registry's
  `PakLocation` (the table of contents is the one record of where bytes are).

## As built: the cook does not hold or reread the assets (part of Q1-P3)

- **Memory.** A cooked asset is its length, its hash and where its bytes come
  from (`pulsar_package::shipped::ShippedFile`): the source file, or its cook
  handler run again, which must then give the same bytes (`CookCallback`); the
  pack fails naming the asset when it does not. The bytes are let go once they
  are hashed and searched for ids and machine paths, except text a handler wrote
  (small, and the likeliest to differ between calls). `pulsar_content::write_pak_set_from` loads only the
  entries it writes, a 64 MiB batch at a time, and checks each against its
  hash: a file edited in between fails the pack (`PakError::Changed`), and the
  previous set stays.
- **Unchanged files.** `.pulsar/build/cook/hashes.json` has the size, time and
  hash of each binary file whose handler is `copy_file_for_cook`. One whose
  size and time are the same is not read. The handler, the ids and the
  references are worked out on every cook, so the record depends on no engine,
  plugin or profile. It is rewritten in place with the files of the last cook,
  and dropped when a file is not what it says.
- **Always read:** text files (their text decides what else ships, and whether
  they may), render graphs, and assets with a handler of their own (`.mesh`,
  `.material`, `.particles`): a handler does not say what it read.
- **Shipping** builds use no record.
- Measured with `pulsar package --skip-build` on 2,423 files, 4.2 GB, Windows,
  files in the disk cache: unchanged 4.2 s before, 2.0 s after; peak memory
  8.9 GB before, 0.05 GB after (0.2 GB for a first pack, which takes as long
  as before).

## As built: skipping the Rust build (#2469)

Build and Build & Run (not Publish) start no Cargo process for a platform's Rust
build when nothing it reads has changed: `pulsar_project::native` decides,
`ui_build/src/runner/reuse.rs` drives it. The stamp is
`<project>/.pulsar/build/stamps/<target>-<debug|release>.json` (one file per
pair), deleted before Cargo runs and written after it succeeds. The log (target
`build`) says `Cargo is not run`, or `Running Cargo: <what differs>`.

Compared: the command and its variables; `rustc -vV`; the editor executable and
plugin libraries; the variables Cargo and its tools read (by name prefix, plus
every `rerun-if-env-changed` and `env!`); every `.rs` and `Cargo.toml` under
`src/` (generated Rust beside classes excluded), `scripts/`, `platforms/`,
`.pulsar/build/`, `.pulsar/sdk/` and each local package compiled (every file of
a package with a build script); the dep-info of local packages (a shared
library's files are in that of the program that links it); build scripts'
`rerun-if-changed`, in Cargo's older (`<out>/../output`) and newer
(`<out>/../run/stdout`) build folder layout; `.pulsar/project/`, `.pulsar/plugin/`, `Pulsar.toml`, root
`Cargo.toml`, both lockfiles, the content key, `rust-toolchain(.toml)` and Cargo
config files; and the size and time of the built programs and libraries.

Cargo runs when anything differs or cannot be read, when a file changed while
it ran, for other targets than this machine's, with `Update` or `Clean` steps,
with `--config`/`-Z` arguments, on a remote project, and when a config file
uses `include`. Registry and git dependencies are taken as the lockfiles pin
them. The entry package's lockfile is the project's plus the engine's entry for
every crate the project does not lock (`scenedb_impl`, `profiling_impl` and
what only they use), so a build that runs Cargo looks nothing up online for
them and uses the engine's versions (`pulsar_platforms::entry`). A `Clean` step
forces a build. Not built: the binary describing itself (section 3), a cook
cache of what handlers make, PIE states.

## 9. Issues log

- The cook still reads every asset that has a cook handler of its own, meshes
  above all, and every file an `AssetIdReader` handles. Skipping them needs the
  handler to say which files it read. Every class is compiled on every build.
- Cooked levels are held in memory until they are packed.
- `PakSet::read` holds one lock across a whole entry's reads; parallel
  readers of different containers wait on each other. Positional reads per
  container would remove that.
- `pulsar_project`'s generated `main.rs` (project generation plan, P2) must
  emit the content key the same way `core_project_builder` now does.
- An `--target-dir` or `--profile` in a build configuration's extra arguments
  is not seen by the pack step's output folder (it asks `cargo metadata` and
  maps Debug/Release); the build would then put the binary elsewhere.

(empty)
