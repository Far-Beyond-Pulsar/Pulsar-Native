# Pulsar-Native development commands
# Usage: just <command>
# Install just: https://github.com/casey/just

project := "pulsar_engine"

# The implementation libraries behind the shared APIs. The editor loads them at run time and nothing depends on
# them, so building the editor alone does not build them. They must be built in the same cargo invocation as the
# editor (the same package selection), or the editor refuses to load them. For the same reason the run recipes
# build and then start the executable itself: `cargo run -p pulsar_engine` selects fewer packages and rebuilds.
# `impl_features` are the features the editor turns on in an API that its implementation must match.
impls := "-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack"
impl_features := "scenedb_impl/gpu"
# The same beside a program with no renderer (a dedicated server, the load test).
server_impls := "-p profiling_impl -p scenedb_impl --features scenedb_impl/telemetry"

# Windows has no `sh`; every recipe here is a plain command line, so PowerShell
# runs them unchanged and no recipe needs a platform-specific variant.
set windows-shell := ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command"]

# ── Build ────────────────────────────────────────────────────────────────────

# Build the engine (default)
build:
    cargo build -p {{project}} {{impls}} --features "{{impl_features}}"

# Check compilation without producing binaries
check:
    cargo check

# Check that a game without its renderer compiles for the browser, as CI does (needs LLVM: clang, llvm-ar)
check-web:
    bash scripts/check-web.sh

# Build release
release:
    cargo build -p {{project}} {{impls}} --release --features "{{impl_features}}"

# Build the editor and every plugin (release): each plugin is its own DLL, built with the editor in one
# cargo invocation (their feature sets must match) and installed where a cargo-built editor looks:
# plugins/editor in the repository root. The shared libraries and std go beside the executable in
# target/release. Run the editor afterwards from the repository root as target/release/pulsar_engine.exe
# (a plain `cargo run` rebuilds it with another feature set, which the plugin DLLs no longer match).
# One folder serves both profiles: the profile built last is the one that is installed.
plugins:
    cargo run -p plugin_builder -- --release --out "{{justfile_directory()}}"

# The same in debug (not measured: the shared libraries may exceed the Windows export limit).
plugins-debug:
    cargo run -p plugin_builder -- --out "{{justfile_directory()}}"

# The same, installing the plugins into another folder (another checkout's root).
plugins-to out:
    cargo run -p plugin_builder -- --release --out "{{out}}"

# Run the engine; arguments go to the editor. (The executable needs Rust's std library on the search path.)
[windows]
run *args: build
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "debug/pulsar_engine.exe") {{args}}; exit $LASTEXITCODE

[unix]
run *args: build
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$target/debug" DYLD_LIBRARY_PATH="$lib:$target/debug" "$target/debug/pulsar_engine" {{args}}

# Build the editor with EVERY installed plugin linked into the executable (release): no plugins/editor
# libraries and no plugin_builder run, one binary. The same plugins the DLL setup loads (plugins/installed
# with its editor registrations, render_bps among them). The shared libraries (wgpui, ui, profiling,
# reflection, SceneDB, Helio) stay shared libraries beside the executable, so each linked plugin uses
# the editor's copy of them. A library of a linked plugin left in plugins/editor by `just plugins` is
# skipped by the loader; a plugin that exists only as a library (hub-installed) still loads.
# Not the default: `just release` / `just plugins` are the DLL setup.
# The executable needs Rust's own std library next to it (every crate links it dynamically, `-C prefer-dynamic`):
# `cargo run` finds it through PATH, a double-clicked or directly launched executable does not, so the recipe
# copies it beside the executable, as plugin_builder does. Beside the executable afterwards: pulsar_engine,
# std-<hash>, the six shared libraries (*_dylib) and DirectML.dll. Run it from the repository root.
[windows]
build-linked:
    cargo build -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $sysroot = (rustc --print sysroot); Copy-Item (Join-Path $sysroot "lib/rustlib/*/lib/std-*.dll") (Join-Path $target "release") -Force; Write-Host "Run $target/release/pulsar_engine.exe from {{justfile_directory()}}"

[unix]
build-linked:
    cargo build -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; cp -f "$(rustc --print sysroot)"/lib/rustlib/*/lib/libstd-*.* "$target/release/" 2>/dev/null || true

# Build (as above) and run the editor with every plugin linked; arguments go to the editor:
#   just run-linked --project-path C:/path/to/project
# Run from the repository root (the editor finds plugins/ and assets/ there).
[windows]
run-linked *args: build-linked
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "release/pulsar_engine.exe") {{args}}; exit $LASTEXITCODE

[unix]
run-linked *args: build-linked
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$target/release" DYLD_LIBRARY_PATH="$lib:$target/release" "$target/release/pulsar_engine" {{args}}

# Run the editor and change the engine's own code while it runs (docs/public/docs/engine-dev/building/live-edit.md): save a Rust file
# of the engine, a plugin or Helio, and the running editor has it. Enter starts the editor again with the
# open work. Arguments go to the editor:
#   just live --project-path /path/to/project
# Every plugin is linked in, as an edit of one is brought into the program that has it. Release on
# Windows, whose linker does not take the shared libraries of a debug build (docs/public/docs/engine-dev/building/ci.md).
[windows]
live *args:
    cargo run --locked --manifest-path tools/live_edit/Cargo.toml -- --build "--release -p {{project}} {{impls}} --features pulsar_engine/link-plugins,{{impl_features}}" -- {{args}}

[unix]
live *args:
    cargo run --locked --manifest-path tools/live_edit/Cargo.toml -- --build "-p {{project}} {{impls}} --features pulsar_engine/link-plugins,{{impl_features}}" -- {{args}}

# Build ONE self-contained editor (release): every installed plugin linked in, and the frameworks and
# Rust's std linked statically, so no *_dylib library and no std-<hash> sits beside the executable
# (docs/public/docs/engine-dev/foundations/plugin-system.md, "Static bundle"). .cargo/static-bundle.toml turns `prefer-dynamic` off.
# It builds into <target>/static, so the default build and the plugin libraries built for it stay as
# they are. Plugin libraries cannot be loaded by this editor. Not the default.
[windows]
build-static:
    $base = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; cargo build -p {{project}} --release --no-default-features --features static-bundle --config .cargo/static-bundle.toml --target-dir (Join-Path $base "static")

[unix]
build-static:
    cargo build -p {{project}} --release --no-default-features --features static-bundle --config .cargo/static-bundle.toml --target-dir "${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}/static"

# Build (as above) and run the static bundle; arguments go to the editor:
#   just run-static --project-path C:/path/to/project
[windows]
run-static *args:
    $base = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; cargo run -p {{project}} --release --no-default-features --features static-bundle --config .cargo/static-bundle.toml --target-dir (Join-Path $base "static") -- {{args}}

[unix]
run-static *args:
    cargo run -p {{project}} --release --no-default-features --features static-bundle --config .cargo/static-bundle.toml --target-dir "${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}/static" -- {{args}}

# Open an example project from assets/examples (voxel_planet, voxel_moon, voxel_desert, voxel_blocks, voxel_worlds)
example name="voxel_planet": release
    just _start-release --project-path assets/examples/{{name}}

[private]
[windows]
_start-release *args:
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "release/pulsar_engine.exe") {{args}}; exit $LASTEXITCODE

[private]
[unix]
_start-release *args:
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$target/release" DYLD_LIBRARY_PATH="$lib:$target/release" "$target/release/pulsar_engine" {{args}}

# ── Load test ─────────────────────────────────────────────────────────────────

# Build the editor, every plugin library and the load tester in one cargo invocation, then load each library in
# a process of its own and all of them together (tools/load_tester). Installs into target/load-test/install.
[windows]
load-test *args:
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $install = Join-Path $target "load-test/install"; cargo run -p plugin_builder -- --release --out $install --with load_tester; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $env:PATH = "$(Join-Path $target 'release');$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "release/load_tester.exe") $install {{args}}; exit $LASTEXITCODE

# Load-test a game's multiplayer server: a headless server and headless players in two processes, over the real
# transport with loss and delay, and a report of tick time, bytes and memory (tools/net_bots,
# docs/public/docs/engine-dev/multiplayer/load-testing.md). `just net-bots --bots 100 --objects 10000 --out <folder>`; no GPU is used.
[windows]
net-bots *args:
    cargo build --release --locked -p net_bots {{server_impls}}; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(Join-Path $target 'release');$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "release/net_bots.exe") {{args}}; exit $LASTEXITCODE

[unix]
net-bots *args:
    cargo build --release --locked -p net_bots {{server_impls}}
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$target/release" DYLD_LIBRARY_PATH="$lib:$target/release" "$target/release/net_bots" {{args}}

# A player in a browser: serves a world and the page to join it with, at http://127.0.0.1:8788 (tools/page_player).
# `just page-player --check --loss 0.05` has a browser and a desktop player join instead, and compares what they see.
# Needs the target wasm32-unknown-unknown, LLVM (clang, llvm-ar) and wasm-bindgen at the version in Cargo.lock.
[windows]
page-player *args:
    cargo build --locked -p page_player {{server_impls}}; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(Join-Path $target 'debug');$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "debug/page_player.exe") {{args}}; exit $LASTEXITCODE

[unix]
page-player *args:
    cargo build --locked -p page_player {{server_impls}}
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$target/debug" DYLD_LIBRARY_PATH="$lib:$target/debug" "$target/debug/page_player" {{args}}

# ── Test ──────────────────────────────────────────────────────────────────────

# Run this repository's tests, as CI does. Submodules are tested in their own repos.
test:
    bash scripts/run-tests.sh

# Run only the tests that your change can affect: the changed crates and those that use them directly, in one
# build and one test run. `just test-affected --dry-run` names them first. What goes to staging gets `just test-all`.
[windows]
test-affected *args:
    python scripts/test-affected.py {{args}}

[unix]
test-affected *args:
    python3 scripts/test-affected.py {{args}}

# Run the submodules' tests too.
test-all:
    bash scripts/run-tests.sh --all

# Interpreted vs generated Rust: both profiles, since overflow and wrapping
# behaviour is where a debug and a release build could disagree
conformance:
    cargo test -p pulsar_script_conformance
    cargo test -p pulsar_script_conformance --release

# The render regression suite (tools/render_regress, docs/public/docs/engine-dev/rendering/render-regression.md): the cases the
# plugins contribute (regression/cases.toml), each a GPU run of a built executable, judged against
# stored references with tolerances from a measured noise floor; a report and exit 1 on a failure.
# `just render-regress-build [cases]` first, then `just render-regress run [cases] --lock <gpu lock script>`,
# `bless <cases>`, `list`, `measure <dir>`.
# The build is one cargo invocation for the tool, the cases' executables and the implementation libraries
# they load (see `impls` above); the tool names the executables and the features that selection gives the
# implementation libraries (`plugin_builder::implementation_arguments`), so it is built first and again with them.
render-regress-build *cases:
    cargo build --release --locked -p render_regress {{impls}} --features "{{impl_features}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(Join-Path $target 'release');$(rustc --print target-libdir);$env:PATH"; $build = & (Join-Path $target "release/render_regress.exe") exes {{cases}}; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; Invoke-Expression $build; exit $LASTEXITCODE

# Runs the built tool itself: `cargo run -p render_regress` selects fewer packages and rebuilds the shared
# libraries under the cases' executables.
render-regress *args:
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(Join-Path $target 'release');$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "release/render_regress.exe") {{args}}; exit $LASTEXITCODE

# Flies the editor's viewport camera, near and far, and measures it (tools/editor_flight; "Camera flights" in
# docs/public/docs/engine-dev/building/mcp.md): `just editor-flight --project <dir> --out <dir>`. Builds the editor with every plugin in it
# (as `just build-linked`) and the tool in one cargo invocation: a tool built by another one rebuilds the shared
# libraries under the editor, which then does not start. `--editor <exe>` flies another editor.
[windows]
editor-flight *args:
    cargo build -p editor_flight -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path "{{justfile_directory()}}" "target" }; $env:PATH = "$(Join-Path $target 'release');$(rustc --print target-libdir);$env:PATH"; & (Join-Path $target "release/editor_flight.exe") {{args}}; exit $LASTEXITCODE

[unix]
editor-flight *args:
    cargo build -p editor_flight -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"
    target="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$target/release" DYLD_LIBRARY_PATH="$lib:$target/release" "$target/release/editor_flight" {{args}}

# Test a specific crate together with the dynamic implementation libraries
# (`profiling_impl`, `scenedb_impl`, `pulsar_workspace_hack`) in one unified
# feature selection: `cargo test` alone does not build `cdylib` targets, so we
# build `--lib` first (producing matching `scenedb_impl` / `profiling_impl`
# shared libraries) and then run `cargo test`.
# Extra arguments are forwarded to cargo test (e.g. `just test-crate foo -- bar`).
test-crate name *args:
    cargo build -p {{name}} {{impls}} --features "{{impl_features}}" --lib
    cargo test -p {{name}} {{impls}} --features "{{impl_features}}" {{args}}

# Release variant of `test-crate` (matching `render-regress-build`'s profile).
test-crate-release name *args:
    cargo build --release -p {{name}} {{impls}} --features "{{impl_features}}" --lib
    cargo test --release -p {{name}} {{impls}} --features "{{impl_features}}" {{args}}

# What should pass before a release, as far as one machine can check it.
pre-release: fmt-check clippy arch test
    cargo metadata --locked --format-version 1 {{ if os_family() == "windows" { "> $null" } else { "> /dev/null" } }}
    cargo audit

# ── Lint ──────────────────────────────────────────────────────────────────────

# Lint this repository's crates, as CI does. Submodules are linted in their own repos.
clippy:
    bash scripts/clippy.sh

# Lint or test one plugin as its own CI does: `just plugin-ci lint fog`.
plugin-ci task plugin:
    bash scripts/plugin-ci.sh {{task}} plugins/vendor/{{plugin}}

# Lint the submodules' crates too.
clippy-all:
    bash scripts/clippy.sh --all

# Layer gate (architecture/layers.toml): core and editor depend on no plugin or
# tool and name no kind beyond architecture/kind-names.txt; `--update` records
# fixed violations. Then the file access gate: who lifts clippy.toml's ban on
# std::fs is in architecture/std-fs-allowed.txt. Then the plugin gate: how plugins
# use each other, with architecture/plugin-access-allowed.txt. Then the SDK gate:
# a game has every file its crates embed. Then the design gate: editor panels follow
# the design system, with architecture/design-allowed.txt. Then the shader row gate: a
# shader's buffer structs have the layout of their Rust ones, with
# architecture/shader-rows.txt. All are tools/repo_check.
arch *args:
    cargo repo-check arch {{args}}

# Style ratchet (architecture/STYLE.md, architecture/style-baseline.json): function
# and file length, process comments, println, unwrap, Result<_, String>. Counts
# may only fall; `--update` lowers the baseline, `--report` prints the totals.
style *args:
    python scripts/style-check.py {{args}}

# Pulsar-Native's own crates; submodules format in their own repos (#1375).
fmt:
    cargo repo-check fmt --fix

# Fail on a formatting difference without modifying files.
fmt-check:
    cargo repo-check fmt

# Lint GitHub Actions workflows, actions and Dependabot config with arbitre.
# Requires arbitre and shellcheck on PATH; shellcheck checks `run:` scripts.
arbitre:
    arbitre

# ── Codegen drift guard (#652) ────────────────────────────────────────────────
# Fast always-on probe: generated blueprint actors compiled against the
# pinned crates inside pulsar_game's own test binary.
ci-drift-probe:
    cargo test -p pulsar_game --lib blueprint_codegen_drift

# Heavy end-to-end check: generate a full game project into a temp dir and
# cargo-check it against current pins (catches manifest/patch-table drift the
# fast probes cannot). First run compiles the whole engine dep tree; later
# runs reuse a shared target dir.
ci-drift-check:
    cargo test -p pulsar_game --test integration generated_project_compiles:: -- --ignored --nocapture

# ── Packaging (#926) ──────────────────────────────────────────────────────────
# Package a project as a standalone game: `just package <project> <out>`.
package project out profile="shipping":
    cargo run -p pulsar_package --bin pulsar -- package --project {{project}} --out {{out}} --profile {{profile}}

# Build the editor's Linux release archive into target/package, for glibc 2.28.
[linux]
package-linux:
    CARGO_TARGET_DIR=target/linux-container scripts/in-linux-container scripts/package-release.sh --platform "linux-{{arch()}}" --out target/package

# Package the smoke-test project, copy it away, run it headless and check
# begin_play, a spawn and an event handler ran (what CI runs).
package-smoke:
    cargo build -p pulsar_package {{impls}} --features "{{impl_features}}" --all-targets
    cargo test -p pulsar_package {{impls}} --features "{{impl_features}}" --test smoke -- --nocapture

# ── Submodules ───────────────────────────────────────────────────────────────

# Init all submodules
submodule-init:
    git submodule update --init --recursive

# Pull latest for all submodules
submodule-update:
    git submodule update --remote --recursive

# Status of all submodules
submodule-status:
    git submodule status

# ── Vendored deps ────────────────────────────────────────────────────────────

# Update a vendored submodule to latest and fix up Cargo.toml if needed
# Usage: just vendor-pull <path>
vendor-pull path:
    git submodule update --remote {{path}}

# ── Info ──────────────────────────────────────────────────────────────────────

# Show all workspace members
members:
    cargo tree --workspace --depth 0

# Show the crate tree for the engine
tree:
    cargo tree -p {{project}}

# ── Clean ─────────────────────────────────────────────────────────────────────

clean:
    cargo clean

# Where the target directory's disk goes, and what `clean-stale` would remove (read-only).
# Arguments go to scripts/target-disk.ps1 (-TargetDir, -Keep, -ScanDir D:/ ...).
disk *args:
    pwsh -NoLogo -NoProfile -File scripts/target-disk.ps1 -ReportOnly {{args}}

# Prune a target directory to bounded size: keep the newest 3 builds of every crate, drop the rest,
# plus old incremental data, stale plugin_compat copies and idle game target dirs. Dry run by default;
# `just clean-stale --apply` deletes. `just clean-stale -ScanDir D:/ --apply` also removes idle scratch
# target dirs (tb*) next to it. See AGENTS.md, "Disk and target directories".
clean-stale *args:
    pwsh -NoLogo -NoProfile -File scripts/target-disk.ps1 {{args}}

# Run tsc over the generated TypeScript declarations and sample classes (needs Node)
check-typescript-declarations:
    cargo test -p pulsar_script_ts --test tsc -- --ignored

# ── Release branches ──────────────────────────────────────────────────────────
# main -> staging -> prod: `just release-branch status`, `cut`, `release` and `release-fix`.
# They only say what they would do; `--apply` pushes. Pushing a release publishes it.
release-branch *args:
    bash scripts/release-branch.sh {{args}}

# ── Submodule pins ────────────────────────────────────────────────────────────
# Fail unless every submodule pins a commit on its upstream default branch (or
# is listed in .github/submodule-pin-exceptions.txt); what CI runs.
check-submodule-pins:
    bash scripts/submodule-pins.sh check
