# Building a game: what the engine generates, and how it builds

A user writes code in the project's `src/` folder and scripts anywhere in the
project, and presses Play or Build. They never edit a file the engine generates.
How to write a game in Rust is [`docs/rust-game-code.md`](../docs/rust-game-code.md);
this page is how the engine turns the project into a program.

```
sync                scripts              cargo                cook and pack         run
Pulsar.toml,   ->   each language   ->   the game, only  ->   Content/ beside  ->   the program
src/, scripts/      compiles its         when something       the program           reads its content
-> .pulsar/build/   classes to modules   it reads changed
```

| Step | Owner |
|---|---|
| Generate the Cargo workspace | `pulsar_project::sync` |
| Compile scripts to modules | each `Language`'s compiler (`SCRIPT_LANGUAGES.md`) |
| Decide whether Cargo runs | `pulsar_project::native`, driven by `ui_build/src/runner/reuse.rs` |
| Cook and pack the content | `pulsar_package`, `pulsar_content::pak` |
| Order the steps | three callers, each its own: Build & Run (`ui_build/src/runner`), Play (`ui_level_editor`'s `pie.rs`), `pulsar package` (`pulsar_package`) |

## The project's folder

| Path | Whose | Committed | What |
|---|---|---|---|
| `Pulsar.toml` | user | yes | name, version, plugins, `[rust.dependencies]` |
| `src/` | user | yes | the game's code, and script classes; nothing generated |
| `scripts/<crate>/` | user | yes | optional extra crates; engine crates as `{ workspace = true }` |
| `extensions/<plugin>/` | user | yes | the project's own plugins (`PLUGIN_SYSTEM.md`) |
| `Cargo.toml` | generator | yes | the workspace; every path relative, so it is the same on every machine |
| `Cargo.lock` | generator seeds it, then Cargo | yes | starts from the engine's |
| `.pulsar/sdk/` | generator | no | the engine's crates a game links, copied here on each machine |
| `.pulsar/build/code/` | generator | no | package `game_code`: compiles `src/` (only when it has sources) |
| `.pulsar/build/game/` | generator | no | the game: library (setup) and executable |
| `.pulsar/build/play/` | generator | no | the Play in Editor library |
| `.pulsar/build/classes/` | the game, when it runs | no | class folders written from Rust classes |
| `.pulsar/build/generated.json` | generator | no | what was generated, and its hashes |

There are no marker comments and no opt-outs. A user who wants another build
setting sets it in `Pulsar.toml`. The file drawer hides the generated files
(`pulsar_project::generated`), and compiling `src/` skips them. The generator adds
its folders to the project's `.gitignore` once.

**Module rule.** Each `.rs` file directly in `src/`, and each folder with a
`mod.rs`, is a module of the game's crate. Below that, ordinary Rust rules.

A project made before this layout is moved to it on its first sync: the files the
old builder generated go to `.pulsar/trash/old-build/` (`pulsar_project/src/legacy.rs`).

## Generation: `pulsar_project::sync`

It copies the SDK, reads the project into a `ProjectModel`, renders every file in
memory and writes what differs. It knows no plugin and no language: a language
that compiles to native code registers `pulsar_language::native::NativeLanguage`
(the Rust plugin: `plugins/vendor/rust/src/native.rs`), and the generator writes
what it is handed. Nothing has changed: it writes nothing and costs a stat walk.
So Build, Play, `pulsar package` and the hot reload tool all call it first.

Applying (`apply`):

1. Each file whose content differs from disk is written, atomically.
2. Each file in the old record that is not generated any more is deleted, with any
   folder that leaves empty.
3. A generated file edited by hand is overwritten, and reported.
4. A file that exists, differs and is **not** in the record was not written by the
   generator: the sync fails with `SyncError::Unowned` before writing anything.
5. The record is written last, so an interrupted sync is redone by the next one.

### The engine's crates in a project

No Cargo file in a project holds a machine's path. The engine crates a game links
are copied into `.pulsar/sdk/`, and every Cargo path points there.

- **The SDK index** (`sdk::SdkIndex`): the engine's local packages a game's
  dependency graph activates, each with its SDK-relative directory; the name
  of every crate in that graph; the engine workspace's `[workspace.package]`,
  `[workspace.dependencies]`, `[patch]` and `[profile]` tables; the installed
  plugins' descriptors; the engine's `Cargo.lock`. Its fingerprint (a hash
  of all of it) identifies the engine a project was generated from.
  - **Cargo computes the graph**, not a re-implementation of its resolver:
    `cargo tree --locked -e normal,build --target all` from the game crate's
    engine dependencies and every installed runtime plugin root. Features,
    targets, optional dependencies and `[patch]` redirects are Cargo's own
    answer. Verified first: Cargo reads no manifest of an *inactive* optional
    path dependency of a package that is not a workspace member, which every
    mirrored package is, so the editor-only side of a plugin (its `editor`
    feature's crates) is never mirrored.
  - **Each package inherits from its own workspace**, found the way Cargo
    finds it (`package.workspace`, else the nearest `[workspace]` at or above
    it that does not exclude it). That is not always the engine's: Helio is a
    workspace of its own (excluded from the engine's), and its crates inherit
    from it. The index carries every such workspace's tables
    (`SdkIndex::workspaces`) and each package's (`SdkPackage::workspace`).
  - **Installed plugins** are the normal dependencies of the engine's
    `installed_plugins` crate (the set the editor links), not every workspace
    member with a descriptor: the workspace also holds test-fixture plugins.
  - For a checkout the index is built on demand and cached in the mirror's
    record, keyed by a hash of the workspace manifest, the lockfile, and each
    indexed package's manifest and descriptor; a package can only become
    reachable through a change to one of those. For an exported SDK it is
    `pulsar-sdk.json`, written by `EngineSdk::export` (the release pipeline's
    call) from the same code.
- **The SDK source** on this machine, found by `EngineSdk::locate()`:
  `PULSAR_SDK` when set; an install's `sdk/`
  (`InstallLayout::sdk_dir`, added to the Hub/engine contract); or the source
  checkout, found by walking up from the running executable (a workspace root
  whose `[workspace.dependencies]` has `pulsar_game` at a path). Never
  `CARGO_MANIFEST_DIR`. Missing → a clear error; nothing is written.
- **The mirror** (`.pulsar/sdk/`, gitignored): each indexed package copied
  under its SDK-relative directory, so the index's relative paths just gain a
  `.pulsar/sdk/` prefix. Copied: everything in the package directory except
  `target/`, dot-files and dot-directories, the package's top-level `tests/`,
  `benches/` and `examples/`, and nested packages (mirrored on their own when
  the game uses them). Each manifest is **normalized** the way `cargo package`
  does it: inherited `workspace = true` values resolved (path dependencies
  rebased onto the package), and dev-dependencies, lints, test/bench/example
  targets and workspace-root tables removed. An SDK package's lints are not
  the game's: its `deny`s must not fail a game build. Normalizing is
  idempotent, so an exported (already normalized) SDK mirrors through the
  same code.
- **Mirroring is incremental**: `.pulsar/sdk/sdk.json` records, per file, the
  source's size and modification time and the output's size. A file is
  rewritten when its source changed, its output is missing or resized, or
  (manifests) the index changed; files the SDK no longer has are deleted with
  any folder left empty. A fresh clone, a new machine or an engine upgrade
  rebuilds the mirror on the next sync; an unchanged one costs a stat walk.
  The mirror is per-machine Cargo input, so it is written to the real disk
  (`sdk/fs.rs`, the crate's one `std::fs` module), never through a remote
  project's provider.
- Scripts crates say `pulsar_game = { workspace = true }`, resolved through the
  root `[workspace.dependencies]`.

Cargo's own lockfile records path dependencies without a path, so
`Cargo.lock` is portable too. It is seeded from the engine's when the project
has none or the engine fingerprint changed: the engine's entries win, and the
project keeps only the crates the engine does not lock at all (a second
version of an engine crate would make the engine's bare-name references
ambiguous, so it is dropped, and so is any kept entry that refers to such a
crate by bare name). Cargo prunes and extends it on the next build.

What the root manifest carries from the engine is what applies to the game's
graph: a `[workspace.dependencies]` or `[patch]` entry only for a crate in the
graph (or one the game crate names), a local one only when the mirror has it;
`[profile.*.package]` overrides only for crates in the graph, so Cargo has
nothing to warn about.

## Rust classes

A Rust class is the same thing as a Blueprint or TypeScript class: listed, placed,
overridden per instance, spawned and called the same way. `#[pulsar::class]`
(`pulsar_game::class`) is a component, its lifecycle (`pulsar_game::Class`) and a
class definition (`pulsar_class::code`); `#[pulsar::methods]` makes its methods
callable from scripts. A class is made of components and traits; there is no
inheritance.

- **Id:** from the name, or from `renamed_from` to keep it over a rename.
- **Components:** `requires(SomeComponent)` takes the type. The generated
  `crate::plugins` re-exports each enabled plugin's component crate
  (`plugins/vendor/<kind>/component`), which exports its components at its root; a
  plugin of one crate that provides classes (physics, input) is its own.
- **The editor learns the classes when the game first runs** (Play or Run), not
  after a Build alone. A packaged game does not depend on that.
- `end_play` is not called for a despawned object.

A script class whose `compile_target` is `rust` is generated as Rust into the game
crate and compiled, but the game still runs its module: nothing binds a placed
object to the compiled form yet.

## Script natives of the project's own code

The packager links neither `src/` nor `scripts/`. When scripts do not compile
against the engine alone and the project has code, `pulsar_package` builds the game
for this machine, runs it with `--export-natives <file>`
(`pulsar_script_vm::NativeManifest`, `target/pulsar/natives.json`) and compiles
again with what the game lists. A name in neither fails. Play in the editor still
compiles against the editor's natives, and component events declared only by the
project's code are not listed.

## When Cargo does not run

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
forces a build.

Play has its own, simpler check: it reuses its library when the engine's stamp
matches and no `.rs` or `.toml` file under the project is newer
(`pie.rs`, `any_source_newer`). A project with no code of its own needs no library:
Play compiles its scripts and starts.

**A generated project must not build into the engine's target directory.** It
compiles the engine from the copy, and the shared libraries have the same names, so
each would overwrite the other's. Play and the tests set their own. Build & Run and
`pulsar package` honour `CARGO_TARGET_DIR`: an editor started with it pointing at
the engine's target would damage the engine's build.

## Content: cook and pack

`BuildSteps::pack_content` (on by default) runs before each platform's build: the
runner calls the host's `pulsar_content::ContentPacker` (`pulsar_package`), which
cooks, then packs into `Content/` beside the program in Cargo's own output folder.
`cargo run` and the built program both find it there (`ContentRoot::discover`).
`pulsar package` writes the same set into `<out>/Content`.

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
  platform's entry program (`pulsar_platforms::entry`) compiles it in and installs it
  (`pulsar_game::standalone::install_content_key`) before content is found;
  `ContentRoot::packaged` refuses a pak set without it.
- **Build step:** `BuildSteps::pack_content` (on by default, shown in the
  configurator), `Step::PackContent` before each platform's build. The runner
  calls the host's `pulsar_content::ContentPacker` (registered by
  `pulsar_package`, linked by the editor binary): cook, then pack, logged
  under the `pack` target in the build's task, so it shows in the build
  dashboard. `pulsar package` uses the same cook and writer.

What the cook reads:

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

## Not built

- **One owner of the whole order.** The three callers share generation and packing,
  not the sequence.
- **Rust code that reloads as a library** while Play runs. Such a library must share
  the editor's framework DLLs, which needs identical crate hashes, and a game
  compiled from the SDK copy hashes differently. Play rebuilds its whole library
  after a code change. A game started with Build & Run does change its code while
  it runs: `HOT_RELOAD.md`.
- **A binary that says what it can run.** Nothing checks that a module's natives
  exist in the program before it starts; a mismatch is a link error at play time.
  The design was: the program lists its natives, components and events in a record
  beside it, written after each build.
- **Play states** ("ready", "needs a build", "the last build failed") shown on the
  button before it is pressed.
- **A cook cache of what handlers make.** An asset with a handler of its own is
  cooked on every build, because a handler does not say what it read.
- **Triggers.** Generation does not run when a project opens or `Pulsar.toml`
  changes, only before a build. There is no command for it.

## Known problems

- **A path of the engine's machine in a game.** `helio_component/src/subsystems.rs`
  looks for built-in assets under `CARGO_MANIFEST_DIR/../../../assets`, which in a
  game is `.pulsar/sdk/assets`. Files a crate embeds from outside its own folder
  must be listed in the root `Cargo.toml` (`[workspace.metadata.pulsar] sdk-files`);
  the SDK gate (`cargo repo-check sdk`, part of `just arch` and CI) fails when one is not.
- **Native extension crates** (`native/<crate>/`, `native_libs.rs`) are a second
  convention for user Rust, outside the workspace.
- **A game's build prints the engine's warnings:** the copied crates are path
  dependencies, for which Cargo does not cap lints.
- **The first sync on a machine needs the network:** `cargo tree --target all`
  downloads other platforms' crates.
- **A remote project** has no local folder for its SDK copy; where that lives is
  undecided.
- **Android's `[package.metadata.android]`** has no replacement now that
  `Cargo.toml` is generated.
- `--target-dir` or `--profile` in a build configuration's extra arguments is not
  seen by the pack step, which then writes `Content/` in the wrong folder.
- `PakSet::read` holds one lock across an entry's reads, so parallel readers of
  different containers wait on each other. Cooked levels stay in memory until packed.
