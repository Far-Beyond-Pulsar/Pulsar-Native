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
| Meta Quest | the Android APK under Quest's name; with the OpenXR loader, a VR app (section 6) | none | never compiled or run in VR; no in-headset UI |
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

Read through from the code on 2026-12-22 (#2268, nothing run on Linux). Fixed: a build for this
machine (no platform selected) and `pulsar package` were not given the Linux link flags; the flags
replaced a user's `CARGO_TARGET_<TRIPLE>_RUSTFLAGS`; users sharing `/tmp` shared one asset cache.
Open: a folder packaged on Windows has no executable bits (`chmod +x` after copying); the asset cache
is in `/tmp`, which is memory on many distributions.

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

Built on 2026-12-22 (#2271) and **not compiled or run**: no headset was available.

| Step | As built |
|---|---|
| Choice | `project.quest` (Project Settings, Quest, VR; `platform_quest/src/vr.rs`): "Runs As" Automatic (default: VR when the loader is in the project, else the flat panel as before), VR (the build fails without the loader) or Flat |
| Install | The loader requirement offers **Install** in the build window. Any platform plugin may attach a `pulsar_platforms::Install` (name, source, size, licence, function) to a requirement; `ui_build` shows it, runs it as an editor task with progress only on the click, and checks the platform again. Quest's (`platform_quest/src/install.rs`) fetches `openxr_loader_for_android` 1.1.65 through `pulsar_download`, refuses anything but the pinned size and SHA-256, writes the arm64 library to the loader path and its Apache-2.0 licence beside it, and never replaces a file. The APK carries the library without that licence text |
| Loader | The engine does not carry `libopenxr_loader.so` and nothing links it. By hand: take `arm64-v8a/libopenxr_loader.so` from `org.khronos.openxr:openxr_loader_for_android` on Maven Central (an `.aar`, a zip; Apache-2.0; source <https://github.com/KhronosGroup/OpenXR-SDK-Source>) and put it at `platforms/quest/libs/arm64-v8a/` ("OpenXR Loader" sets another path). `apk::package_with` carries it, with the NDK's `libc++_shared.so` if it needs it |
| Manifest | VR and `IMMERSIVE_HMD` categories on the `MAIN` filter, head tracking feature, `com.oculus.supportedDevices` (Quest 2, Pro, 3, 3S), the OpenXR permissions, service queries and runtime broker, `singleTask`, landscape, not resizeable |
| Entry | `entry::headset_activity`: `android_main` calls `pulsar_game::android::run_headset`. A user's own `platforms/quest/pmain.rs` that does not stops the build |
| Instance | `helio_xr::XrInstance::create` initialises the Android loader and enables `XR_KHR_android_create_instance`; the host puts the activity (not the application) into `ndk_context` first |
| Device, session, frames | `pulsar_game::headset`: OpenXR makes the Vulkan device, two eye renderers, `xrWaitFrame` paces the game, session states pause, unfocus and end it |
| Controllers | `pulsar_vr::gamepad` turns them into one pad, published as `GamepadChanged`; the input plugin reads it as `Pad` controls |

Not built:

- Screen UI and menus are not drawn into the headset, and there is no pointer in it.
- Walking follows the character's body, not where the head looks; hand and controller poses do not reach gameplay.
- Each eye has its own renderer (twice the cost and video memory); single-pass multiview is not used.
- A lost device ends the game; the system's recentre is not handled (the view recentres on focus and level load); the menu button has no binding.
- A pipeline and settings that hold the headset's frame rate. Performance is unknown.

To try on a headset, in order (stop at the first failure and read its log):

1. The flat app (no loader in the project, or "Flat"): the headset appears in the device list as
   "Meta Quest ...", Build & Run installs it, the panel opens, the content unpacks and the log arrives.
2. With the loader: the build's manifest is accepted by `cargo-apk`, the log has `OpenXR ready` and the
   runtime's name (the loader finds the runtime).
3. A frame in both eyes, then head tracking (scale, roll, standing height), then the level.
4. Controllers: every `Pad` control, and that they release when the system menu opens.
5. System menu, leaving and returning, taking the headset off, quitting.
6. Memory and frame time (the Galaxy S25 run of the flat app was killed for memory).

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
| `pulsar_download` | no managed downloads |
| `helio_component` | cooks RGBA8 only (no block encoder) |
| `pulsar_script_vm`, `pulsar_boundary` | no library loading |
| `pulsar_std` | no Blueprint node registry (`linkme` has no wasm32 support) |

Building needs LLVM (`clang`, `llvm-ar`): `zstd-sys` and `ring` are C.

Check: `cargo check -p pulsar_game --target wasm32-unknown-unknown --keep-going --locked`.

What still stands between `pulsar_game` and the browser, from `cargo tree --target
wasm32-unknown-unknown` and a text search of the sources (2026-12-22; nothing was compiled, and the
search includes test code):

| Blocker | Where | Why | Stops |
|---|---|---|---|
| `zstd-sys` (C) | `zstd`: saves and packed content | needs `clang` and `llvm-ar` for wasm32 | the build, without LLVM |
| `ring` (C and assembly) | `pulsar_net` | same | the build, without LLVM |
| `dylib` crates | `scenedb_api`, `profiling_api`, `reflection_dylib` | no dynamic libraries on wasm32 | `cargo build` (not `check`) |
| `Instant::now`, `SystemTime::now` | mostly `pulsar_game`, `engine_backend`, `helio_component`, `pulsar_net`, `pulsar_std`, `helio-core` | panic in a browser | run time |
| threads and `thread::sleep` | `editor_task_queue`, `helio_component`, `engine_backend`, `pulsar_net`, `pulsar_game`, `helio-tasks`, `rayon` | cannot spawn | run time |
| `pollster`, `block_on` | `helio-core`, `helio-pass-tsr`, `engine_fs`, `engine_backend`, `helio-pass-postprocess` | the browser's thread may not block | run time (adapter and device first) |
| `std::fs` | `engine_fs`, `engine_state`, `pulsar_class`, `pulsar_game`, `pulsar_content` | no disk | run time |
| `notify` | `engine_fs` watchers | nothing to watch | unverified whether it compiles |
| `inventory` registrations | the whole engine | wasm32 runs them only if the module's constructors are called | unverified |

Order: (1) LLVM, then the check below until it is clean; (2) decide how the three `dylib` crates link
statically, then `cargo build`; (3) the renderer comes up (clock, adapter and device without
blocking); (4) content and settings without a disk; (5) no threads; (6) registrations, then packaging.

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
