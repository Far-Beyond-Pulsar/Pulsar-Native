# Platform plugins: where each stands, and plans for the rest

Status on 2026-12-05. How the pieces work is in `.agents/GAMEPLAY.md` ("Entry points", "Target
platforms and devices"). This file is what is not done.

"Written" below means the code exists. It is not "done": a platform is done when a build of a real
project has started on that platform from the editor and its log arrived. **No platform has passed that
yet.**

| Platform | Written | Evidence it works | Main gap |
|---|---|---|---|
| Android | entry, APK, install, launch, logs, backgrounding, exit reason, icon, target SDK | built, installed and started from the editor on a Galaxy S25; its log arrived. Android killed it 38 s after content loaded: out of memory | the game's memory use |
| Windows | entry, package folder with C++ runtime, console setting, signing, launch, logs | a package folder was built from the editor (before the runtime, console and signing work) | verify |
| Linux | entry, link flags, package folder, launch, logs | none | verification on Linux |
| macOS | entry, `.app`, signing, notarisation, launch, logs | none; never built on a Mac | all verification |
| iOS | entry, `.app`, signing settings, install, launch, console | none; never built on a Mac | all verification; touch; lifecycle |
| Meta Quest | the Android APK under Quest's name | none | it is not a VR app |
| Web | refuses the build before Cargo | none | the engine does not run in a browser |

The launch and log contract compiled and ran in the user's build of 2026-12-05. Written after that
build, so not compiled: the Windows runtime, console and signing work, the Linux link flags, the macOS
signing and notarisation, the Android exit reason, icon and target SDK, and the running game's
measurements (desktop and Android; iOS reports none) with the dashboard charts that show them.

Estimates are rough and assume access to the hardware named.

## 0. Compile and test what exists (all platforms, first)

1. `cargo check` of `pulsar_platforms`, `pulsar_content`, `pulsar_game`, `pulsar_package`,
   `engine_state`, `ui_build` and every `platform_*` plugin; then their tests (release for `ui_build`:
   its debug test binary does not link).
2. Cross-check `pulsar_game` for `aarch64-linux-android`: `android.rs` compiles for no other target.
3. `just arch`, clippy on the touched crates.

Done when: all pass. Estimate: under a day.

## 1. Android

1. **Memory and storage.** The kills and black screen were the pak containers being read whole into
   memory (`ContentFsProvider` lacked `open_read`; fixed, not yet run). Still open: the game unpacks
   every packed asset to a cache before starting (`ContentRoot::asset_root`), so the content takes its
   space twice on the device, and a build packs the whole project whatever the startup level uses.
2. Confirm in the Build Dashboard: the "Running the game" line, the game's lines, Stop, a quit from a
   script, a forced panic, a native crash, unplugging the cable.
3. Leave and return to the app: surface recreation (retried if it fails), simulation pause and the
   low-memory callback (asset budgets halve, unused payloads drop) are written; run them on a device.
   The memory budgets follow the phone (`.agents/MEMORY.md`, `shared_memory_budget_percent`).
4. Touch: the first finger is the pointer (`pulsar_game::touch`): menus and buttons work, a drag
   looks, a press is the primary button. There is no way to walk yet: on-screen sticks, or raw touch
   events for the input plugin to bind.
5. Audio pauses in the background: the audio service holds every voice 500 ms after the ticks stop;
   check on a device.
6. Release readiness: release keystore setting, `.aab` for store upload. (Icon and target SDK settings
   are written; the target stays 30 unless the project says otherwise.)

Done when: the voxel project is playable on the phone from one click and its log is in the dashboard.
Estimate: 2-4 days for 1-3, depending on what fails after setup; about a week for 4-6.

## 2. Windows

1. Build & Run to this machine; check the package folder, the dashboard log, Stop, multiplayer copies.
2. Copy the folder to a machine without Rust or Visual Studio and start it: confirms the carried C++
   runtime. Check that a release build opens no console, and sign with a test certificate.
3. Icon and version resource.

Done when: the copied folder starts on a clean machine. Estimate: 2-3 days.

## 3. Linux

1. Check the `$ORIGIN` rpath on a built program (`readelf -d`).
2. Build and run on a Linux machine; check on a clean one (glibc version, Vulkan loader, ALSA).
3. A `.desktop` file and icon; optionally an archive or AppImage.

Done when: the folder starts by double click on a clean machine. Estimate: 3-5 days with a machine.

## 4. macOS

1. On a Mac: build, confirm the `.app` starts, its libraries resolve through `@loader_path` and the log
   arrives. `install_name_tool` and `codesign` calls have never run.
2. Icon, high-DPI check, Intel and Apple silicon.
3. Distribution: sign with a Developer ID and notarise; the game may need entitlements under the
   hardened runtime.

Needs: a Mac. Estimate: 3-5 days for 1-2, about a week with 3.

## 5. iOS

1. On a Mac with a simulator: build, package, install, launch; confirm `simctl launch --console-pty`
   delivers the log and ends when the app does.
2. Fix what an iOS app needs and the game lacks: `pulsar_game`'s entry is a plain `main`; check winit's
   start there, where content is read from inside the bundle, and where writable files go.
3. A device with a provisioning profile; `devicectl --console`.
4. Touch input and background audio, shared with Android.

Needs: a Mac, an iPhone, a developer account. Estimate: 1-3 weeks; unknown until step 1.

## 6. Meta Quest

First: run today's flat APK on a headset (days). Then VR:

1. A game-side XR host: `pulsar_game` has no OpenXR path, and `pulsar_vr_runtime` depends on the editor's
   renderer and a desktop device. Split what a game can use out of it.
2. `helio-xr` on Android: `XR_KHR_loader_init_android`, `XR_KHR_android_create_instance`, the activity
   handle, the SDK version. Touches Helio: load the `helio-architecture` skill.
3. Package `libopenxr_loader.so`; manifest entries for head tracking, the VR intent category,
   permissions and supported devices. Not before 1 and 2: a VR manifest without a VR runtime hangs on
   the headset.
4. Controllers into the input plugin; a pipeline and settings that hold the headset's frame rate.

Estimate: 3-5 weeks to a head-tracked game; performance work on top.

## 7. Web

The engine does not build for `wasm32` yet, and the platform plugin still refuses the build. The goal
is a standalone game, not the editor.

Done (#2272, the dependency graph; `pulsar_game/tests/web_dependencies.rs` keeps it): what a browser
lacks is a target-specific dependency of the crate that owns it, so native graphs are unchanged.

| Owner | On the web |
|---|---|
| `engine_fs` | no SQLite file index (`file_index_web.rs`: no project has one) |
| `profiling_api` | no `database` module |
| `engine_backend`, `editor_task_queue`, `engine_fs` | tokio's channels only; no runtime, no `ash` |
| `pulsar_core` | `TaskPool` runs on the browser's event loop |
| `engine_state`, `pulsar_auth` | no Discord, no sign-in or credential store (types only) |
| `pulsar_language` | no managed downloads |
| `helio_component` | cooks RGBA8 only (no block encoder) |
| `pulsar_script_vm`, `pulsar_boundary` | no library loading |
| `pulsar_std` | no Blueprint node registry (`linkme` has no wasm32 support) |

Building needs LLVM (`clang`, `llvm-ar`): `zstd-sys` and `ring` are C.

Check: `cargo check -p pulsar_game --target wasm32-unknown-unknown --keep-going --locked`.

Left, in order:

1. Whatever that check still reports in Rust.
2. Link implementations statically: `scenedb_api`, `profiling_api` and `reflection_dylib` are `dylib`
   crates, which `cargo build` refuses for wasm32 (`cargo check` does not), and their implementations
   are loaded at run time. A crate type cannot differ by target, so this needs a decision. A web
   program then calls `install` before the first use (and `profiling_impl` drops its `database` table).
3. Run time: `std::time::Instant` and `SystemTime` panic (`web-time`), threads fail to spawn
   (task queue services, rayon, watchers), `pollster::block_on` cannot wait for the adapter or device.
4. Content over HTTP or origin storage instead of the disk.
5. Script natives and Blueprint nodes register through `linkme` and `not(wasm32)` macros: a web game
   has none of `pulsar_std`'s yet.
6. Package: `wasm-bindgen`, a page, a local server; launch in a browser and relay the console as the log.
7. Renderer limits on WebGPU.

Estimate: 6-8 weeks to a rendered level, 10-14 to a usable game. Decide whether it is wanted at all.

## Order

0, then 1's memory step (a phone is here), then 2. 3 to 5 wait for their machines. 6 and 7 are projects of their own.
