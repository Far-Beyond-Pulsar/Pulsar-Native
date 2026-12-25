# Gameplay: Build & Run, role spawning, the player character

How the editor's Build & Run packages and launches a game, how a level's gameplay roles become
actors and what their scripts hear, the default player character, input latency, and what is known to be missing.
Measurements of the built game are in [GAME_PERFORMANCE_LOG.md](GAME_PERFORMANCE_LOG.md).
The trait and role machinery is `.agents/TRAITS.md` ("What runs when a level plays"); the component
lifecycle is `.agents/COMPONENT_LIFECYCLE.md`; the MCP tools that drive and observe all of it are
`.agents/MCP.md`.

## Build & Run, as built

The toolbar's Build split button runs the selected build configuration
(`.pulsar/build_configurations.toml`, `engine_state::build_config`; `Build & Run` is one of the defaults)
through `ui_build::run_configuration`. Its steps, in order, each part of one editor task (`Build: <name>`,
log = the build's output, shown live in the Build Dashboard):

1. **Regenerate core project files** (`pulsar_project::sync`): the engine SDK mirrored into
   `.pulsar/sdk/`, the generated crates under `.pulsar/build/` (the game, the Play library, the crate of
   `src/`), the root virtual-workspace `Cargo.toml` and `Cargo.lock`. The user writes only `Pulsar.toml`,
   `src/` and `scripts/`. A project of the previous builder is migrated first (its files move to
   `.pulsar/trash/old-build/`). See `.agents/GAME_CODE_AND_BUILD_PLAN.md`.
2. **Pack content** (`pulsar_package::pack_content`, through the `pulsar_content::ContentPacker`
   registration): compile every class with each language plugin (`ScriptLanguage::compile_project`),
   verify and link every module against the engine's natives and the project's declared events, cook
   levels and classes, snapshot the plugins' folders (`plugins/<Name>/`, the Gameplay plugin's
   `PlayerCharacter.class`), and write the pak set to `<target dir>/<profile>/Content/` next to where
   the game binary will be.
3. **Build** `cargo build` of the package the target platform made around the project ("Entry points"
   below; `CARGO_TARGET_DIR` and `.cargo/config.toml` are honoured: the output folder is Cargo's own
   answer). Skipped, with no Cargo process, when nothing it reads has changed since the last build of
   this machine's target (`.agents/QUICK_BUILD_PLAN.md`, "As built: skipping the Rust build"); the log
   names what made it run.
4. **Run**: the platform plugin starts the game, watches it and collects what it says, wherever it
   runs; the engine starts no game itself. `ship` is given a `LaunchRequest` (arguments, variables,
   copies, a `GameOutput` sink) and answers `ShipOutcome::Running` with a `RunningGame`, a future that
   passes lines on until the game ends; dropping it stops the game (the Stop button, `build_stop`).
   `ui_build` (`runner/game.rs`) writes those lines into the **build task's log**, after the build's own
   output and a "Running the game on <device> now" line, so the Build Dashboard shows one log. A
   failure keeps its last error output as a crash report (`.pulsar/crash-reports/`).
   - This machine (`pulsar_platforms::ship_here`: Windows, Linux, macOS): the program with its
     libraries' folders on the library path, once per multiplayer instance, stdout and stderr piped.
   - Android and Quest (`platform_android_api`): install and start with `adb`, then follow `adb
     logcat` (main, system, crash and events buffers) from before the install: every line logged
     under the app's user (the game's, Android's, the graphics driver's), every other line naming
     the app, its user or its process (install, start, windows, end), and a native crash's report. The game's standard output and error are among those lines, under
     `RustStdoutStderr` (the native activity's glue forwards them).
     The game writes how it ended (`pulsar_content::device_log`); a crash or a vanished process is
     found too. When the watch ends the app is force-stopped. The run step's arguments are not passed.
     **Adreno shader rule:** on the Galaxy S25 (Adreno 830) a pipeline whose shader hands a large
     struct to a function **by value** can fail with `VK_ERROR_UNKNOWN` ("Failed to link shaders"),
     every time or only sometimes, and the device is lost. `Camera` and `SkyFrame` did; pass the
     fields the function reads (`helio_view_clipped`, `gbuffer_motion`, `cloud_layer_params`,
     `sky_has_clouds` do). The SPIR-V is valid: only the device shows it.
   - iOS: `simctl launch --console-pty` / `devicectl ... --console` (never run).
   `cargo run` in a project folder does not start the game.

Failures are not silent: a failed step shows the failure dialog (one card per compiler error) and is a
**finding** in the Problems panel (`ui_build/src/findings.rs`: sources `Build` and `Game`, replaced by
the next build or run): a failed build, a game that could not start, a game that crashed. The task log
keeps a multi-line error as one row per line (`editor_task_queue::TaskLog::push`), so the dashboard shows
all of it.

### Entry points

A project holds no `main`. Before every check or build the target platform's `prepare` makes a package
in `<target dir>/pulsar/entry/<platform>/` (`pulsar_platforms::entry`) that Cargo is given with
`--manifest-path` and the project's `--target-dir`: a minimal `pmain.rs` over the generated game library
(`.pulsar/build/game`), with the project workspace's patches, profiles and lockfile (paths made
absolute). Desktop, web and iOS platforms make a program (`<package>_game`); Android and Quest a `cdylib`
with `android_main`. `pmain.rs` holds the content key.

`pmain.rs` is hidden in that folder by default. The project setting "Entry Files" (project settings,
Build) writes it to `platforms/<platform>/pmain.rs` instead; removing its generated marker keeps the
user's edits. `pulsar_package`'s command line builds the game through the same `prepare`, so it needs a
platform plugin for its target.

The shared APIs load their implementations at run time (`scenedb_impl`, `profiling_impl`:
`entry::IMPLEMENTATION_LIBRARIES`), and nothing links them. `prepare` therefore adds them to the made
manifest, from where each API comes and with the API's features, and `Preparation::cargo_args` names
them with `--package` beside the game. Every package carries them.

### Target platforms and devices

The engine knows no platform's tools. A platform is a plugin that makes one `PlatformSupport`
registration (`crates/core/pulsar_platforms`): which targets it handles, the requirements a build of
them has, the settings Cargo needs, and, optionally, how to package a finished build, find devices and
put the package on one.
Shipped, one plugin each (`plugins/vendor/platform_*`): Windows, macOS, iOS, Linux, Android, Meta
Quest and Web. A target no plugin handles (BSD, Solaris, Redox, Fuchsia, consoles) builds with plain
Cargo and is not checked; consoles cannot be built at all, their SDKs being under non-disclosure.
Code two platforms share is in a plugin's `api` crate: `platform_android_api` (Android, Meta Quest),
`platform_macos_api` (macOS, iOS).

**Requirements.** Before the first step of a build, every platform the plan compiles for is checked
(`pulsar_platforms::preflight`); something missing stops the build there, naming it and how to get it.
The configurator lists the same checks under the selected platforms. Nothing is downloaded or
installed and no licence is accepted on the user's behalf.

| Platform | Checked | Build settings |
|---|---|---|
| Windows | the Rust target; Visual Studio C++ tools and the Windows SDK (MSVC), or MinGW-w64 (GNU) | none |
| Android, Meta Quest | the Rust target; the SDK; an NDK with the target's compiler at API level 26; `cargo-apk`; a JDK (`JAVA_HOME`, else Android Studio's) | exactly the compilers and compiler flags `cargo-apk` gives its own Cargo run (below), `CARGO_TARGET_DIR`, `ANDROID_NDK_HOME`/`ROOT`, `ANDROID_HOME`, `JAVA_HOME`, the NDK's tools first on `PATH` |
| macOS, iOS | a Mac, the Xcode SDK, the Rust target | none |
| Linux | the Rust target; on Linux, `cc` and `pkg-config`; elsewhere a cross linker, reported but not required | linker flags: search the program's own folder (`$ORIGIN`), the engine's `--allow-multiple-definition`, `lld` on arm64 |
| Web | the Rust target; "Web runtime", always missing | none |

The Rust target is asked of the toolchain the *project* builds with (`rustup`, run in its folder),
which need not be the engine's.

**Devices.** Beside the Build button the toolbar has a target-device control (`ui_build::device`),
"This device" by default. Each platform plugin looks for its own devices (`adb`, from which the Quest plugin
takes the headsets; `xcrun` on a Mac, elsewhere Apple devices on USB, listed but greyed because iOS
builds ship from a Mac), and each answer joins the list as it arrives. A device two plugins report
under one id is listed once. It rescans when the list is opened. A device is greyed, with the
reason, unless the selected configuration's platform checkboxes include a platform it runs (a
configuration with none checked means this machine). A run of a configuration this machine
cannot run goes to the connected device that can, without choosing it, when there is just one; with
several the user is asked to choose. With another device chosen, a successful build is
followed by a `Shipping to <device>` task: the platform plugin installs it, and starts it when the
configuration has a run step.

**Packaging.** What a device installs is the platform's business. After each successful Cargo build of
a target, `ui_build` calls the platform's `package` (when it has one) with a `PackageRequest`: the build
folder, the game package as Cargo describes it, the profile and Cargo arguments, the packed content
(when the build packed it) and an output folder (`<target dir>/<triple>/<profile>/package/`). It returns
the artifact, which `ship` is given, or the error the build fails with. `ui_build` knows no format.

**Desktop packages** (`pulsar_platforms::folder`, Windows and Linux): a folder
`package/<game>/` with the program, the shared libraries it names (followed from the program and the
implementations through the build folder, `deps/` and the toolchain's libraries) and `Content/` (hard
linked where the disk can). A Run starts that program (`ship_here`). `pulsar_package`'s command line
copies the libraries beside the program for this machine's target only. A Windows MSVC package also
carries Visual Studio's redistributable C++ runtime; the project settings `project.windows` say whether
release builds open a console window (not by default; the entry's `windows_subsystem`) and name a
certificate thumbprint and timestamp server that `signtool` signs the package's own files with.

**Apple packages** (`platform_macos_api::bundle`): `<game>.app` with an `Info.plist`, the libraries
found beside the program (`@loader_path`) and the content. macOS apps keep program and libraries in
`Contents/MacOS` and content in `Contents/Resources` (the macOS entry sets `PULSAR_CONTENT_DIR` to
it), and are signed ad hoc, for this machine, unless the project settings `project.macos` name a
signing identity (hardened runtime, secure timestamp; optional entitlements) and a `notarytool`
keychain profile (submitted, waited for, stapled). iOS apps are flat; a simulator's is signed ad hoc, a device's needs the project settings
`project.ios` (bundle id, signing identity, provisioning profile).

**Android app settings** (`project.android`) include the app icon (a PNG, packaged as
`mipmap-xxxhdpi/ic_launcher`) and the target SDK (unset: the manifest's, else `cargo-apk`'s 30).
A game whose process vanishes without saying it ended is looked up in `dumpsys activity exit-info`
(Android 11+), so that a kill for memory is reported as one.

**Measurements of a running game.** `LaunchRequest::metrics` takes `GameSample`s (the game's memory,
resident and swapped, and processor use; the device's), every field optional. `ship_here` samples the
copies it started (sysinfo); the Android plugins read `/proc` over `adb`; the iOS plugin reports
none. Once the game of a build runs, the Build Dashboard's resource charts show these in place of the
build's, and a chart nothing is reported for says so. Graphics memory is not in them.

**Web** cannot be built: the runtime loads shared libraries (the API dylibs and their
implementations), reads content from disk, links SQLite and native code, and runs its own threads. The
platform reports a missing "Web runtime", so a build stops before Cargo.

**Running on a device** is the platform's too (`ship`, step 4 above). Installing and starting are
part of the build: the build dashboard stays running until the device has the game, and a failure is a
failed build, with the failure dialog and a finding.

An Android game is set up (the game library's `setup`) only once its content is unpacked, and ends by
returning from `android_main`: ending the process made Android start a failed game again, endlessly.

**Android packages** (`platform_android_api::apk`, shared by Android and Meta Quest) are made with
`cargo-apk`, which wraps the game's library in a `NativeActivity` app:

- A project needs nothing Android-specific in it: the entry package ("Entry points" above) is built as
  a library.
- `cargo-apk` reads only `[package.metadata.android]` and runs Cargo itself. Packaging adds what it
  needs to the made manifest (never the project's). The build step uses the same compilers,
  `CARGO_ENCODED_RUSTFLAGS` and target directory (`sdk::build_settings`), so the second run compiles
  nothing. The first build after an NDK or settings change compiles the whole game.
- The shared libraries the game loads (`libscenedb_api.so`, `libreflection_dylib.so`,
  `libprofiling_api.so`, `libstd-<hash>.so`) stay shared. `cargo-apk` does not look in the Rust
  toolchain, so the standard library is handed to it, and the finished APK is checked for every library
  the game needs and every content file.
- Project settings (`project.android`, Project Settings, Plugins, Android): where content goes
  (automatic, inside the APK, beside it; automatic puts it inside up to 2048 MiB), the package id, the
  app's name, the orientation. What a manifest's `[package.metadata.android]` already says is kept
  except where a setting says otherwise.
- Signing: Debug and Release builds use the Android debug key (`~/.android/debug.keystore`, made if
  missing); `CARGO_APK_RELEASE_KEYSTORE` and `CARGO_APK_RELEASE_KEYSTORE_PASSWORD` replace it. A
  Shipping build requires them.

**Content on Android.** Inside the APK it is assets with an index (`pulsar_content::bundle`); the game
unpacks it into its own storage the first time it starts, on a thread of its own while the event loop
runs (`pulsar_game::android`), and again after an install with other content. Its assets are unpacked
once more for the file-based loaders (`ContentRoot::asset_root`; what earlier content unpacked is
removed first, `remove_other_assets`), so content takes its space up to
three times on the device (the compressed APK included). Beside the APK, installing from the editor
pushes `Content/` to `/sdcard/Android/data/<id>/files/Content` (changed files only) and opens it to
the game (`chmod -R a+rX`: a folder the shell makes is closed to the app, which then finds no content
in it; seen after a fresh install), and the APK alone does not run. An APK holds at most about 4 GB.

**Linking.** A game compiles and links for `aarch64-linux-android` (NDK 28). It needs winit's
`android-native-activity` (`pulsar_game`), SQLite exported by the profiling library
(`profiling_api/build.rs`, as on Linux) and LLVM's C++ runtime for `meshopt` (`helio-vg-build`'s build
script; the NDK's `libstdc++` is a stub).

**Background** (Android, iOS): on `suspended` the window drops its surface and the tick loop stops
simulating (`GameControl::in_background`); on return it makes a new surface on the same device and
the time away is not game time. Sounds hold half a second after the ticks stop. Nothing tells gameplay.

**Pause.** `TickLoop::set_paused(true)` calls every `game_hooks::PauseRegistration`, for what a plugin
runs outside the tick: audio holds its sounds at once. The next tick is the resume; there is no hook for it.

**Missing:** an APK from this packaging has not yet been installed or started on a device. There are
no touch controls. The Quest package is the flat Android app: no VR manifest, and `pulsar_game` has no
OpenXR path (the editor's VR runtime depends on the editor's renderer and a desktop device). Desktop
folders and Apple apps have not been made or run since they were written, and the Apple paths have
never run on a Mac. The list of targets itself is still
`engine_state::build_config::TargetPlatform`, not something plugins add to.

**Logos.** Each platform plugin's icon (`icon.svg`) shows the platform's logo to identify the target
it builds for. They are drawn in-tree, not the owners' artwork, except Meta's, which is the
Simple Icons 16.38.0 tracing (CC0 artwork). The Android robot is reproduced or
modified from work created and shared by Google and used according to terms described in the Creative
Commons 3.0 Attribution License. The other marks belong to their owners and are used without a
licence from them; nothing implies their endorsement.

### Pack failures that name a missing event or native

The pack step compiles the project's classes against what the **loaded plugin libraries** registered, so a class from
one library and an event or native of another library of an older build gives "no event `input::IA_Jump.triggered` is
declared" or "no native function ... is registered". The error now ends with the libraries' load report (directory, the
libraries that did not load and why, the ones much older than the newest) and the command that fixes it
(`ui_build::runner::pack::with_library_hint`). A pack right after launch (8 s) and a pack after a full
`plugin_builder` run both succeed here; the failure needs libraries from different builds in the directory the engine
loads (the checkout's `target/release/plugins/editor` held libraries from 22 Nov that no longer load against a current engine;
`plugins/editor` held ones from 23 Nov).

### Generated games and SceneDB

SceneDB is the submodule `crates/external/scenedb`, used by path. `pulsar_project` writes a
game's manifest from the engine's own (`PROJECT_GENERATION_PLAN.md`), so a game uses the engine's SceneDB and nothing in
the game tooling names a revision. "Multiple versions of crate `pulsar_scenedb`" in a game build means the engine that
wrote the manifest is older than the sources: rebuild the engine.

### Files of a project's own plugins

A plugin library has its own copy of `engine_fs`, without the host's mounts. Code in a plugin that lists or reads a project's
files must mount the project first (`pulsar_class::find_class_dirs` does), or it doesn't see `plugins/<Name>/`.

## Roles in a session

`ScriptDriver::start_roles` spawns each role the level names as an entity of its class through the world
command path (`TRAITS.md`). Verified in the packaged game from the live game log:

```
Game Mode spawned class=RoleProbeMode
Game State spawned class=RoleProbeState
Player Controller spawned class=RoleProbePad
Player Character spawned class=PlayerCharacter
Starting script instances (begin_play) instances=3   (then 1 for the character)
```

- **Where the character spawns**: `world_settings.player_start` (`[x, y, z]`, metres; the other roles
  are not in the world's space and spawn at the origin). No key: the origin. The key is a plain level
  setting; World Settings has a field for it (`ui_level_editor/src/ui/world_settings/player_fields.rs`).
- **Session scopes**: packaged and headless games, and Play-in-Editor, all run `start_roles` in the
  first script phase after a level is in the world, once per level (see "The game instance and level
  switching"); the editor's own edit mode spawns no roles (a level in the editor is
  data; roles are session objects, never saved).
- **Events a role's script gets**: the trait methods (`GameMode.on_game_start`, ...) through the one
  dispatcher, `begin_play`, `tick` every frame and `end_play` at the session's end (Blueprint nodes
  `begin_play`, `on_tick`, `on_end_play`), and for the possessed pawn the `input::<Action>.<phase>`
  events on its own channel.

### The role probe fixture

`crates/core/pulsar_package/tests/fixtures/role_game` (a level of no objects whose roles name three
probe Blueprints and the Gameplay plugin's character) and `tests/role_spawn.rs`: package it through the
real path, run the packaged content headless the way a game's `main()` does, and check the probes'
counters (hooks heard, `begin_play`, ticks), the four role entities, an `IA_Jump` event reaching the
pawn's Blueprint, and that no role entity outlives the session. The probes are written by a script
(`mkprobe.js`, in this change's scratch notes: counters in class variables, one `log_info` per event).

## Overlap and hit events

`On BeginOverlap`, `On EndOverlap` and `On Hit` (scope `self`) are object events: any object hears
them, whichever of its colliders touched.

- **Who raises them.** Only the physics plugins (3D and 2D). Each reports the shape pairs that
  started and stopped touching with `EventHub::report_contacts`
  (`pulsar_events::contacts`, the neutral contract) and registers a
  `ContactProducerRegistration` (`engine_backend::scene::game_hooks`). The hub publishes once per
  pair of objects, however many shapes or plugins report it, and only where someone listens.
  Nothing runs per frame.
- **Overlap** (either shape is a trigger / sensor): both objects get `BeginOverlap` and later
  `EndOverlap`, with `other`. It also ends when a shape is destroyed, disabled or removed, or its
  simulation goes away; `other` may then be a destroyed object. A collider rebuilt in place (a
  resized trigger) does not end and begin again.
- **Hit** (two solid shapes start touching): both get `impulse`, `point_x/y/z` and
  `normal_x/y/z` (pointing from `other` into the object), `speed` (metres per second at which they
  met) and `surface` and `other_surface` (the surface types of the two physics materials, or what
  a voxel terrain is made of where it was hit; empty in 2D, which has none). It arrives one physics step after the
  touch, with the impulse of both steps. 2D has z = 0. There is no generic "stopped touching"
  event (`collision_exit` on the collider is that).
- **Not reported** (as for the collider events): two shapes that never move (no body on either);
  a character controller walking into static geometry (no contact is solved). Solid ground other
  plugins provide is reported when it belongs to an object (a voxel terrain does), as that object.
- **No physics plugin enabled:** the three nodes are not in the palette, and a graph using them
  fails to compile with a message naming the missing plugin.

The collider component events (`On Trigger Enter (ColliderComponent)` and the rest) remain: they
say which component, and in 3D `trigger_enter` is heard only by the trigger.

## The game instance and level switching

### What a project says

`Pulsar/project.json` is the single source (the game, the packer and the cooked content all read it;
Project Settings > **Game** edits the two keys in place and keeps every other key,
`ui_settings::utils::game`, `pulsar_content::edit_project_file`):

| Key | Absent | `""` | Value |
|---|---|---|---|
| `startup_level` | the editor's `project.default_map` (dev builds), else `scene/default.level`, `scenes/default.level`, `scenes/default_level.json` (`pulsar_content::default_level`) | **no level**: nothing loads until a script asks; no fallback, in the editor, the packer and the game | that level (a missing one falls back to the default, with a warning; the packer refuses it) |
| `game_instance` | none | none | a class folder (`classes/Main.class`); cooked content names it by class id |

The cooked settings keep `""` as `""`. The packer checks the game instance (a project class, with a
compiled module, that the trait index lists as implementing `pulsar.GameInstance`) and fails
otherwise: shipped content carries no trait index, so the game could not tell.

### The game instance

A Blueprint class implementing the **Game Instance** trait (`pulsar.GameInstance`,
`plugins/Pulsar/traits/game_instance.trait.json`; all methods have default bodies): `on_init()`,
`on_level_loaded(level: String)`, `on_shutdown()`. It is **not** a level role: World Settings does
not list it and a level switch does not end it (`pulsar_game/src/scripting/driver/game_instance.rs`).

- **Start** (`TickLoop::start_game_instance`, called by every host after the project's setup enabled
  scripting): spawned as the object `pulsar_game_instance` with its prefab components; its script
  starts at once (`begin_play`, then `on_init`) before any level is read. Native components'
  `begin_play` and the component systems (widgets, audio) start with the first tick, as every
  component's do. While no level is in the world the level roles and `LevelLoaded` wait
  (`ScriptDriver::hold_level_roles`).
- **What is its own**: its object, everything parented under it, and their components. Everything
  else in the world belongs to the level, **including objects it spawns at the root** (spawn a child
  of `Get Game Instance` to keep an object across levels; root objects spawned before the first level
  leave with that level). Its variables, timers, event subscriptions, global scripts and native
  script actors also persist.
- **`on_level_loaded`** runs in the new level's first script phase, after its objects' `begin_play`
  and the roles' hooks (possession completes a frame later). The startup level raises it too.
- **Shutdown** (`TickLoop::end_session`): the level ends first (as in a switch), then `on_shutdown`
  with the game instance's components still live, then its script's `end_play`, then the components
  end. World requests made from `on_shutdown` are dropped. Without a game instance the session ends
  as before.

### Loading and switching levels (`pulsar_game/src/tick/levels.rs`)

One flow for every host: the windowed game, headless and Play-in-Editor (`TickLoop::request_level`,
the `game::load_level` native). A new request replaces one still preparing (latest wins); loading the
current level restarts it.

1. **Prepare**, on the `level-prepare` worker, while the current level runs: read, parse, migrate,
   **validate** (`PreparedLevelFile::validate`: version, ids and parent order, every registered
   component's data decodes), scan classes, resolve roles and the render pipeline. A failure leaves
   the current level as it is; it is logged and reported as a script problem
   (`Load Level 'x' failed: ...`: the PIE Problems panel, a headless run's `problems`).
2. **Commit**, at the start of a tick: `TickLoop::end_level`: possession, `GameMode.on_game_end`,
   `GameEnded`, level scripts' `end_play` (components still live), role entities, then the level
   components' `end_play` (`Session::end_owned`), the objects (sublevels and GPU rows go with them),
   and plugins' level state (`game_hooks::LevelEndRegistration`: physics drops its simulation and
   thread; audio stops what the level's objects play, the game instance's sounds play on). Never
   `end_session`. World requests made by the leaving scripts' `end_play` are dropped. Then the new
   pipeline is selected; hosts follow it (`SceneRenderer::follow_level_pipeline`; the same pipeline is
   not rebuilt; the old one draws until a new one is built).
3. **Hydrate**, `HYDRATION_BUDGET` (4 ms) a tick. While the level is partial **nothing of gameplay
   ticks** (no system, component, script or timer; input is still flushed to the hub, rendering goes
   on). The game instance is paused too. Then the level's roles and `world_settings` become the
   session's (gravity before any physics component begins), and the next tick runs. Physics starts a
   fresh simulation for the level, so it again waits for mesh collider geometry
   (`holds_for_geometry`).

Headless runs (and tests) load blocking: the whole switch happens in the tick that finds the request,
so a run is the same on any machine. A failure of hydration after the commit (what validation cannot
see) is reported and the game runs with what loaded.

**No level.** Before the first level (or when none loads) the renderer runs the fallback pipeline a
plugin offers (`pipelines::FallbackPipeline`; `pulsar.default_pipelines` offers
`Deferred.rendergraph`, which has the widget nodes), so the game instance's widgets draw. The packer
cooks it when the project has a game instance or starts with no level. A loaded level that names no
pipeline still shows the "No render pipeline assigned" screen.

### Saving and loading a game

The `save::` nodes and `TickLoop::{save_game, load_game}`: `.agents/SAVE_GAMES.md`.

### Script nodes (every Blueprint; `scripting/game_natives.rs`, palette category Game)

| Node | Native | Pins |
|---|---|---|
| Load Level | `game::load_level` | `level` (string; the pin editor is the `.level` picker, `pin_type.level = LevelPath`). A level the player left is as they left it; the current one restarts (`.agents/SAVE_GAMES.md`) |
| Set Input Mode | `game::set_input_mode` | `mode` (`Game` or `UI`; a dropdown, `pin_type.mode = InputModeName`) |
| Set Frame Rate Cap | `game::set_frame_rate_cap` | `fps` (integer; 0 removes the cap) |
| Quit Game | `game::quit` | |
| Get Game Instance | `game::instance` | result: the game instance's entity (null without one) |

The rest of the gameplay framework (Get Game Mode / Game State / Player Controller / Player
Character, Respawn Player, Set Spawn Point, End Match, Restart Level, Get Match Time, Is Match
Over, Was Match Won, finding objects by class, the score and interaction components and their
events) is `GAMEPLAY_FRAMEWORK.md`.

All of the table's nodes but Get Game Instance are queued like `world::spawn` and applied by the tick loop after the script phase.
Blueprint pin editors honour any native's `pin_type.<pin>` attribute (the name of a reflected type
with a property editor).

**Frame rate cap** (standalone windows only; not the editor or Play-in-Editor): project setting
`graphics.frame_rate_cap` (Project Settings > Graphics > Frame Rate; 0, the default, is no cap, so vsync is the only
limit), replaced at run time by the node or by `GameControl::set_frame_rate_cap`. Each window's next redraw is a
deadline from `host_pacing::StepPacer::frame_drawn`; a late frame is not repaid. A profiler recording with
`uncap_frame_rate` lifts it. The unfocused throttle of several copies (`PULSAR_INSTANCE_COUNT`) applies to a window
that never had focus too.

**Input mode UI** (`game_control::InputMode`, kept across levels): windowed, the cursor is released
and a click does not capture it; the free camera and the late look stand down; the input runtime
reads no device (`GameplayInputSuppressed`: held actions complete, a key held across the menu counts
again when pressed again). Raw key and mouse events still reach scripts (a pause menu's Escape), and
widgets get the pointer. Back to `Game` captures the cursor at once if the window has focus (the
start of a session is `Game`, captured on the first click, as before). Esc frees the cursor in every
mode. Headless ignores the cursor; the input suppression applies. Play-in-Editor: the Game tab never
grabs the OS cursor; UI mode suppresses gameplay input and the free camera the same way.

**Flying in Play-in-Editor** (`game_control::GameControl::is_ejected`, `embed.rs`): a level with no player
shows through the free camera, which takes the panel's keys (WASD, Space, Shift; a drag with a mouse button
looks). With a player, F8 (`freecam::EJECT_KEY`, Unreal's Eject) goes from the character's view to the free
camera: the character stays where it is and hears no device (`GameplayInputSuppressed`). F8 again puts it down
where the camera is (`GameControl::land`, applied by the next tick to its `Transform`), so one level's far places
(another planet) can be walked in one run. The camera flies faster the higher it is over the ground. A loaded
level ends the flight. Packaged games have no such key.

**Quit Game**: windowed closes the window and ends the session; a headless run stops
(`HeadlessReport::quit`); Play-in-Editor stops Play (PIE ABI v6 `control::QUIT_REQUESTED`).

**Play-in-Editor** plays the level the editor has open, not the default level: the game instance
starts first, and a Load Level in its `on_init` replaces the open level as it would the default one.
Load Level of the open level reads the Play snapshot (`target/pie/play.level`, unsaved edits
included; the ABI passes the open level's name). Stop restores the editor's world from its pre-Play
snapshot, whatever levels were loaded. Saving is refused while Play runs: the world is the game's.
The fast path reuses a built game library only if this editor build made it
(`<library>.engine-stamp`: the PIE ABI and the editor executable) as well as no source being newer.

How others do it: Unreal's `UGameInstance` outlives every `UWorld`; `OpenLevel` tears the world down
and loads the next behind a loading screen; Unity keeps `DontDestroyOnLoad` objects across
`SceneManager.LoadSceneAsync`; `FInputModeUIOnly` / `FInputModeGameOnly` are the input modes.

Tests: `plugins/installed/tests/game_instance.rs` (packaged and headless: order, no level before a
widget click, two switches and a reload, state surviving, nothing left behind, gravity per level, a
failed load, Quit, `on_init`'s Load Level over the default; hydration across ticks with gameplay
held; Play-in-Editor switches and Stop restoring the world).

### Not done

- No loading screen while a level hydrates; the game instance cannot tick during hydration (its
  widgets stay on screen, unchanging).
- No seamless/additive travel: sublevels are `SubLevelDisplayComponent`; there is no streaming of a
  second level beside the current one.
- The input mode's `Game` state has no "capture without a click at start" option.

## The default player character

`plugins/vendor/gameplay` ships `PlayerCharacter.class` (mounted read-only at
`plugins/Gameplay/classes/`): a Blueprint implementing the Player Character trait, on an object with
`CharacterComponent`, `CharacterControllerComponent` (the capsule: `radius`, `height`, `skin_width`,
`step_height`, `slope_limit_degrees`, `snap_to_ground`, `gravity_scale`, all reflected),
`PlayerInputComponent` (mapping `IMC_Default`) and `CameraComponent`. Its graph is generated by
`plugins/installed/tests/regenerate_player_character_graph.rs` (`REGENERATE_PLAYER_CHARACTER=1`).

- **Move / jump / sprint**: `IA_Move`, `IA_Jump`, `IA_Sprint` drive `CharacterComponent` (`set_move`,
  `request_jump`, `sprint`, which walks at `sprint_speed`); its `pulsar.character.move` system turns them into the
  controller's desired velocity and vertical speed. It gets to its speed, and to a stop, at `acceleration` (20 m/s² unless
  set: a walk of 4 m/s in a fifth of a second), and tells an animation that asks where it goes (`.agents/ANIMATION.md`,
  Pose Search).
- **Crouch**: `IA_Crouch` (held: C, or the right face button) sets `CharacterComponent.crouch`, and the component
  does the rest: the controller's `height` becomes `crouch_height`, the walk speed `crouch_speed` (sprinting
  or not), the camera's `eye_offset` comes down with the capsule's top, a jump is
  dropped. The controller changes size with its feet and its object's origin in place, and grows back only where it
  fits (`capsule_height` is what it has), so a character that lets go under a ceiling stays crouched until it is out.
  Not built: a crouched animation.
- **Look and the control rotation**: `IA_Look` feeds the character's **control rotation** and nothing else
  (`CharacterComponent.add_look(x, y)` — the shipped Blueprint passes the look value's two axes; `add_look`
  turns yaw by `look_degrees_per_unit` and clamps pitch between `view_pitch_min` / `view_pitch_max`, so the
  Blueprint has no axis maths). The individual reflected methods `add_control_yaw` / `add_control_pitch` remain
  available for scripts. The control rotation (`control_yaw`, `control_pitch`, `control_roll`, pitch limits
  `view_pitch_min` / `view_pitch_max`) is what the camera and the body read. It lives on `CharacterComponent` (the character plugin), not on a
  separate controller object: the Player Controller role is a Blueprint entity at the origin, so a
  rotation owned by it would need a pawn-to-controller link the roles system does not have yet.
- **Movement is relative to the control yaw**: `set_move(x, y)` (right, forward) is walked along the yaw-only
  right and forward of the control rotation (`movement_direction`: yaw 0 looks along -Z, +X is right, a
  positive yaw turns left), so looking up or down never tilts the walk. `add_movement_input(x, y, z, scale)`
  adds a world direction for one frame.
- **Rotation options** (reflected, in the Properties panel and on the Blueprint node): `use_controller_rotation_yaw`
  / `_pitch` / `_roll` (the body takes the control rotation on that axis), `orient_rotation_to_movement` with
  `rotation_rate` (degrees per second; the body turns the short way to face its walk, the camera keeps the
  control rotation). Demo defaults, third-person style: orient on, controller yaw off. First-person / strafing
  preset: `use_controller_rotation_yaw` on, `orient_rotation_to_movement` off. The character writes a changed rotation
  only (a transform write makes the physics step take the body's position from it).
- **Camera follows the control rotation**: `CameraComponent.use_pawn_control_rotation` (on in the shipped character's
  prefab) takes the view's yaw from `control_yaw_deg` (written by the character each frame) and its pitch from
  `pitch_deg` (the control pitch), ignoring the owner's own rotation. Off: the owner's rotation and the camera's
  own pitch, as before. There is no separate spring-arm component: `arm_length` on the camera is the boom, and
  inherits nothing from the body (so no inherit pitch/yaw/roll options yet).
- Not built: Blueprint helper nodes (Get Control Rotation, Get Actor Forward/Right Vector, make rotation from yaw
  only): the properties are readable and settable from a graph, but there are no dedicated nodes.
- **The camera rig** (`helio_component::CameraComponent`): `eye_offset` (owner space; the character's
  is 0.7 m above its capsule centre), `arm_length` (0: first person, more: third person behind the eye),
  `pitch_deg` and its limits, all reflected properties. The host builds the frame's camera from
  the owner's pose and this rig (`pulsar_game::camera_selection::render_camera`).

### Collision with a level's geometry

A `ColliderComponent` of shape `TriangleMesh` (or `ConvexHull`) with an empty `mesh` is made from the
geometry its object shows **and that of every object under it** (`physics_plugin/src/components/collider_geometry.rs`),
so one collider on a level folder makes everything in it solid. It reads the engine's content geometry
(`content_triangles`, which meshes register), places each object's triangles through the hierarchy
(`world_matrix_of`), and builds the shape on the physics thread (the Bistro: 2.8 million triangles, 0.8 s).

- The simulation does not start while such a collider's level is still loading assets
  (`holds_for_geometry`, capped at 30 s): the packaged game streams meshes in after play begins.
- Not handled: geometry that appears later (a sublevel, a streamed or spawned mesh) does not rebuild the
  collider until the collider itself changes; a mesh named by path in `mesh` is not simulated.
- Every triangle collides, foliage included.

### Input latency

A probe is always on (`pulsar_game::latency`; at most four debug-level log lines a second, target `pulsar_game::latency`, shown with `RUST_LOG=pulsar_game::latency=debug`): one
sample follows the oldest unshown input through ten stamps and nine stages: the OS event (stamped on the raw-input
thread the moment the OS delivers it, see "Input is sampled at the OS" below),
`wait_for_tick` (to the start of the next tick), `input_and_systems` (the schedule and component phase: input
drained, the character, the physics hand-off), `scripts`, `scene_write` (the change window closes),
`wait_for_frame` (to the frame's read of the world), `sample` (the scene step and the camera), `extract_upload`
(scene flush and camera), `render_submit` (recording and submitting the graph) and `present`. While the profiler records, every sample is also
published as scopes on the `Input latency` track (root `Latency::input_to_present`, one child per stage), so it is in
the same recording as everything else: **`profile_latency`** returns each stage's mean, p50, p95, p99 and worst and
its share (MCP.md, "Profiling"). `latency::summary()` is the mean and worst of the last 240.

The stamp after `present` is the earliest the display can show the frame: the present queue (`max_frame_latency`,
1) and the scan-out come after it. Not measured: the monitor. The OS-to-handler time (the winit loop answers events
between frames, so an event that arrives during a 7 ms frame waits for it) used to be invisible, because the first
stamp was taken when the handler ran; it is now inside `wait_for_tick`, and measured on its own as
`Latency::os_to_handler` (the time raw input waited for the event loop: mean 3 to 9 ms in captures, 9 ms when the
frame was 15 ms), so a chain's total is not comparable with one recorded before it existed (the new total contains a
wait the old one did not).

Measured in the packaged release game (RTX 4090, 144 Hz display, Bistro level, mouse turning, the same capture
each time):

| | mean | p95 | wait_for_tick | wait_for_frame | render_submit |
|---|---|---|---|---|---|
| before (60 Hz tick, blocking GPU timestamp readback) | 29.6 ms | 38.9 ms | 9.9 ms | 5.8 ms | 12.7 ms |
| readback no longer blocks | 19.8 ms | 29.8 ms | 7.7 ms | 4.6 ms | 6.6 ms |
| tick follows the display (`simulation.tick_rate_hz`) | 14.5 ms | 16.8 ms | 3.3 ms | 3.5 ms | 6.0 ms |

What moved it: the render graph read the GPU timestamps with `device.poll(wait_indefinitely)` every frame whenever it
owned its device (the packaged game), so the CPU waited for the whole GPU frame before starting the next; and a
fixed 60 Hz tick made every input wait for the next tick (up to 16.7 ms on a 144 Hz display). Earlier work:
the shipped `IA_Look` had a `smooth` modifier (a 55 ms time constant), an exponent 1.6 curve and an actuation
threshold that dropped slow movement; it now has no modifiers (`gameplay_defaults::the_look_action_adds_no_delay_and_drops_no_slow_movement`).
What remains of the 14.5 ms, in order: `render_submit` 6 ms (the Shadow pass's command-buffer finish, 3.3 ms of
it: see "Where a frame goes" below), `wait_for_frame` 3.5 ms and `wait_for_tick` 3.3 ms (the loops run at
different phases; a late-latched look, applying the newest mouse delta to the view when the frame starts, would
remove both for the camera), and the display.

### Input is sampled at the OS (`pointer.rs`, `frame_pacer.rs`)

- **A raw-input thread** (`pulsar-raw-input`, Windows; `pulsar_game::pointer`) owns this process's raw mouse and
  keyboard registration (a message-only window, `RIDEV_INPUTSINK`; direct `user32` declarations so no `windows`
  feature set, and with it no feature hash, changes). It adds mouse motion to a lock-free accumulator and stamps the
  arrival on the latency probe's clock. Because a process has one raw registration per device, winit no longer sends
  `DeviceEvent::MouseMotion` while it runs: the free camera takes the same motion from the sampler
  (`take_view_motion`, drained in `about_to_wait`), where the wait of the event loop is measured too.
- **The sample point.** The tick drains the accumulator where it reads input (`TickLoop::sample_pointer`, ahead of the
  after-input flush) and publishes one `MouseMoved` with the sum: as fresh as the tick, one publish per tick however
  fast the mouse reports. Non-Windows builds feed the same accumulator from the event loop's device events.
- **The frame reads the world after the previous frame's present, and records before it acquires.** Round 2 acquired the
  surface first (the wait for the display) and then read the world; the frame was then recorded while the GPU idled, and the
  period was the CPU's time plus the GPU's (issue 14). `GameWindow::render` now steps the scene and takes the camera
  (`Game::step_scene`, `Game::camera_for_frame`) at the start of the frame, records and submits into its own
  texture, and only then acquires (the display wait) and copies into the image. Input to present with vsync off improved
  (13.2 to 9.8 ms mean); with vsync on, windowed, the mean is 10.4 before and 12.0 ms after (p95 17.4 to 14.6): the
  camera is as old as the wait for the display again, which is the price of the CPU running ahead.
- **The tick is placed just before that read.** Tick `k` is due at `start + k * step` and may run any time within one
  step of it; `FramePacer::next_start` picks the moment that ends it just before the frame's predicted read
  (last read plus the smoothed frame period, minus the tick's high-water cost, the prediction's own error and 0.2 ms).
  The due times never drift (the simulation runs at its rate on average; before, each tick slept `step - elapsed` and
  the game ran slower than real time by the tick's overhead), and a loop that fell four steps behind starts over. When
  frames stop (hidden, occluded) or there is none yet, the tick keeps its timer.
- **World age at the frame's read** (the time from the end of the last tick to `Game::camera_for_frame`, same machine,
  8 ms frames): mean 3.3 ms before, 1.8 ms after (p50 3.3 to 1.3 ms); at 15 ms frames under GPU contention 3.3 to 2.7 ms.
  The p95 stays near 6 ms (a mispredicted frame). Input to present, same capture: 16.3 ms mean before (its first stamp
  at the handler), 14.4 ms after (its first stamp at the OS): `wait_for_frame` 4.9 to 2.5 ms.
- **The late-latched look** (`late_look.rs`, `pointer.rs`, `camera_selection::turned_rig`). The view shows what the
  last tick wrote plus the mouse motion no tick has consumed yet, applied when the frame reads the camera, right before
  its uniforms. The frame never writes the world: it asks the plugins what the pending motion turns the view by and turns
  the camera rig; the next tick drains the same motion and applies it through its own look path, so it is counted once.
  - **Contract** (`engine_backend::scene::game_hooks`): `ControlRotationRegistration` (the character plugin: which
    action turns the control rotation, `ViewTurn` = degrees of yaw and pitch for an action value and the pitch limits)
    and `LookSourceRegistration` (the input plugin: the value an action takes for pointer motion alone). The kernel
    names neither plugin. The handler calls `CharacterComponent::add_look(x, y)` (the shipped `IA_Look` Blueprint does);
    the character owns `look_degrees_per_unit` and the limits, so the tick and the frame use one rule (`ViewTurn::pitched`).
    A character is late-looked only after a graph drove it with `add_look` (`look_driven`): a project whose own class
    maps the look another way keeps the tick's view. The input plugin tells a value ahead only when the mapping is linear
    (scale, negate, swizzle on the entry and the action), no trigger or chord shapes it and no other device (a stick)
    moves the action; otherwise the frame shows the tick's view. The rig is turned only when the camera follows the
    control rotation (`use_pawn_control_rotation`); the body (`use_controller_rotation_yaw`, `orient_rotation_to_movement`)
    is the tick's, as before.
  - **Exactly once**: `PointerSampler` keeps monotonic totals; the tick takes the difference at its sample point and
    brackets itself with a sequence number (`begin_tick` / `end_tick`, odd while it runs). What no finished tick has
    applied is `total - applied`; the frame reads it with the world held and re-reads the world when the sequence changed
    (`read_with_pending_motion`: waits at most 2 ms for a running tick, three attempts, then shows the tick's view). A motion
    is never counted by both the frame and the world, and never by neither.
  - **Tests**: the pending turn equals the tick's write in the same units (`character`: wrap, each pitch limit, inverted
    pitch, a motion split across a tick; `camera_selection`: a turned pawn camera, with an arm, equals the camera the tick
    writes), `InputSystem::pointer_value` equals the value the evaluation reports and is `None` for smoothing, a dead zone
    or a pushed stick, and the sampler/tick protocol (`late_look::tests`).
  - **Setting**: `Pulsar/project.json` `simulation.late_look` (default on). A packaged game reads
    `Pulsar/project.json` (`pulsar_content::ProjectSettings`), where `window.present_mode` lives too, and the project's
    settings files (`.pulsar/project/*.toml`, loaded by `prepare_engine`): editor settings never ship
    (`SETTINGS.md`, "In a built game").
  - **Measured** (packaged game, 165 Hz display, same scenario each time): the mouse look reaches `present` in a mean of
    6.1 ms (p95 9.0) from the OS, against 10.6 ms (p95 16.8) for the tick path of the same build and 13.7 ms (p95 18.7)
    for the build before. `Latency::look_to_present` is its own root on the `Input latency` track. What remains of the 6.1:
    about 2 ms until the frame reads the camera (the frame cadence), 3.8 ms `render_submit`, 0.4 ms extract and present; the
    display's scan-out is not measured. Keys and the mouse buttons still go through the event loop (`os_to_handler` 3.7 ms
    mean) and the tick (`wait_for_tick` 3.5 ms).
  - **Not done**: interpolating the character's pose between ticks (the tick follows the display, so a frame sees a
    new pose every frame; physics steps at 60 Hz and its pose changes every 2.75 frames at 165 Hz: interpolating it
    renders it a step behind, which trades latency for smoothness and belongs to the physics plugin), and patching the camera
    again after the frame is recorded (the 4 ms between the frame's read and its submit; that is a Helio camera late-update).

## Issues found and not fixed

- **A large static floor lets the capsule fall through** (`installed tests character`, a box collider of half extents
  500 x 0.5 x 500 under a capsule falling from 1.5 m: it passed the floor and ended at y = -0.3; 50 and 400 stood at
  y = 0.92; 150 rested 0.4 m low). Not understood and not fixed; the test floors use 50. The voxel project's floor is 400.

- **A mesh collider named by path is not simulated** (only an object's own geometry is; see "Collision with
  a level's geometry"). The voxel project's default level still uses one flat box.
- **Every plugin library has its own `engine_fs` mount state** (`engine_fs/src/virtual_fs/mounts/projects.rs:36`,
  `tree.rs`): code in a plugin library that reads a path under `plugins/<Name>/` must mount the project
  first. Three call sites do now; the structural fix is an attach hook (`_plugin_attach_engine_fs`) like the
  engine-state and settings ones, so the mounts are the host's.
- **The input plugin reports "the input mapping is not in this project"** while the Blueprint compile
  discovers asset events for `plugins/Gameplay/input/mappings/IMC_Default.inputmap`
  (`blueprint_editor_plugin::features::events::asset_events`, a WARN during every pack); the compile
  still succeeds and the events resolve at run time. Not traced.
- **The game's file watcher floods the game log** ("Applying file changes" for the asset cache folder,
  thousands of lines a second at start-up, `editor_task_queue::shared`): it pushes real lines out of the
  20000-line live log buffer. Filter with `exclude_text` for now.
- **The class compile takes 10 s or more per Blueprint** in the pack step (the world-generation class of
  the project); it blocks the build's first minute.
- **Camera possession is still the single-player view target** (`pulsar_game::view_target`,
  `camera_selection`): `ViewTargets` keyed by player, no per-output ownership, no blend, no script nodes.
  The redesign (a renderer-owned possession resource keyed by output with blend and priority rules,
  Set View Target With Blend and Get Active Camera nodes) is **not built**.
- **No MCP tool to focus an object** in the viewport. Camera and screenshot tools exist (`MCP.md`).

Found while making a small game with Blueprints only (2026-11-26). **Not checked again since:** some may be fixed.

- Play in Editor crashed with `HLSL: MissingValue("STAT_BATCHES")` while building the Deferred pipeline (seen once). The
  packaged game built the same pipeline.
- `entity::despawn` leaves the object's script running, and it fails every tick. `world::destroy` is right.
- `Send <Event> to Class` goes nowhere, with no warning, unless a handler has the `class` scope.
- Two MCP tools with one name: the later one silently replaces the first (`plugin_manager/src/tool_bridge.rs`).
- Over MCP you can't create a class, add variables, events or event nodes, compile one class, or send input to the game.
- The packer may leave out assets referenced by id or by type: skeletal meshes, animation graphs, sky and cable
  textures, input mappings.
- The `SM_Torus` shape is about 100 times too large.
- A reflected property write of the wrong type is ignored and reports success.
- Every build opens another Build Dashboard window.
- The saved layout holds absolute paths, so a copied project can open files of the original.
- A Blueprint graph stays blank until the mouse moves over it.
