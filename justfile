# Pulsar-Native development commands: `just --list` shows them, and `just <command>` runs one.
# What the less obvious ones do and why: docs/public/docs/engine-dev/building/just-recipes.md

project := "pulsar_engine"
target_dir := if env_var_or_default("CARGO_TARGET_DIR", "") == "" { justfile_directory() / "target" } else { env_var("CARGO_TARGET_DIR") }
python := if os() == "windows" { "python" } else { "python3" }
# Live edits of a debug build do not link on Windows.
live_profile := if os() == "windows" { "--release " } else { "" }

# The implementation libraries behind the shared APIs, built in the same cargo invocation as the program that
# loads them. `impl_features` are the features the editor turns on in an API that its implementation must match.
impls := "-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack"
impl_features := "scenedb_impl/gpu"
# The same beside a program with no renderer (a dedicated server, the load test).
server_impls := "-p profiling_impl -p scenedb_impl --features scenedb_impl/telemetry"

set windows-shell := ["pwsh.exe", "-NoLogo", "-NoProfile", "-Command"]

# Start a built program with its libraries and Rust's std on the search path.
[private]
[windows]
_start profile program *args:
    $dir = Join-Path "{{target_dir}}" "{{profile}}"; $env:PATH = "$dir;$(rustc --print target-libdir);$env:PATH"; & (Join-Path $dir "{{program}}.exe") {{args}}; exit $LASTEXITCODE

[private]
[unix]
_start profile program *args:
    dir="{{target_dir}}/{{profile}}"; lib="$(rustc --print target-libdir)"; LD_LIBRARY_PATH="$lib:$dir" DYLD_LIBRARY_PATH="$lib:$dir" "$dir/{{program}}" {{args}}

# nebula-rustc beside the editor, which looks for it there to compile on a Nebula cluster. Built as for a release
# package: in Nebula's own workspace, without the engine's shared std (RUSTFLAGS replaces .cargo/config.toml's).
[private]
[windows]
_nebula-rustc profile:
    $env:RUSTFLAGS = "-Cprefer-dynamic=no"; cargo build --release --locked -p nebula-rustc --manifest-path crates/external/nebula/Cargo.toml --target-dir "{{target_dir}}/nebula"
    Copy-Item (Join-Path "{{target_dir}}" "nebula/release/nebula-rustc.exe") (New-Item -ItemType Directory -Force (Join-Path "{{target_dir}}" "{{profile}}")) -Force

[private]
[unix]
_nebula-rustc profile:
    RUSTFLAGS="-Cprefer-dynamic=no" cargo build --release --locked -p nebula-rustc --manifest-path crates/external/nebula/Cargo.toml --target-dir "{{target_dir}}/nebula"
    mkdir -p "{{target_dir}}/{{profile}}" && cp -f "{{target_dir}}/nebula/release/nebula-rustc" "{{target_dir}}/{{profile}}/"

# Build the editor (the default).
[group('build')]
build: (_nebula-rustc "debug")
    cargo build -p {{project}} {{impls}} --features "{{impl_features}}"

# Check that the code compiles, without producing binaries.
[group('build')]
check:
    cargo check

# Check that a game without its renderer compiles for the browser (needs bash, clang and llvm-ar).
[group('build')]
check-web:
    bash scripts/check-web.sh

# Build the editor in release.
[group('build')]
release: (_nebula-rustc "release")
    cargo build -p {{project}} {{impls}} --release --features "{{impl_features}}"

# Build the release editor and every plugin library, and install the libraries in this checkout.
[group('build')]
plugins: (_plugins "--release" justfile_directory())

# The same in debug.
[group('build')]
plugins-debug: (_plugins "" justfile_directory())

# The same as `plugins`, installing into another checkout's root.
[group('build')]
plugins-to out: (_plugins "--release" out)

[private]
_plugins profile out:
    cargo run -p plugin_builder -- {{profile}} --out "{{out}}"

# Build the release editor with every plugin linked into the executable.
[group('build')]
[windows]
build-linked: (_nebula-rustc "release")
    cargo build -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"
    Copy-Item (Join-Path (rustc --print sysroot) "lib/rustlib/*/lib/std-*.dll") (Join-Path "{{target_dir}}" "release") -Force

# Build the release editor with every plugin linked into the executable.
[group('build')]
[unix]
build-linked: (_nebula-rustc "release")
    cargo build -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"
    cp -f "$(rustc --print sysroot)"/lib/rustlib/*/lib/libstd-*.* "{{target_dir}}/release/" 2>/dev/null || true

# Build one self-contained release editor, with no shared libraries beside it.
[group('build')]
build-static:
    cargo build -p {{project}} --release --no-default-features --features static-bundle --config .cargo/static-bundle.toml --target-dir "{{target_dir}}/static"

# Build and run the editor without plugin libraries of its own; arguments go to the editor.
[group('run')]
run *args: build (_start "debug" "pulsar_engine" args)

# Build and run the editor with every plugin linked in: `just run-linked --project-path <folder>`.
[group('run')]
run-linked *args: build-linked (_start "release" "pulsar_engine" args)

# Build and run the self-contained editor.
[group('run')]
run-static *args:
    cargo run -p {{project}} --release --no-default-features --features static-bundle --config .cargo/static-bundle.toml --target-dir "{{target_dir}}/static" -- {{args}}

# Open an example project from assets/examples, with every plugin linked in.
[group('run')]
example name="voxel_planet": build-linked (_start "release" "pulsar_engine" ("--project-path assets/examples/" + name))

# Run the editor and bring saved Rust changes into it while it runs.
[group('run')]
live *args:
    cargo run --locked --manifest-path tools/live_edit/Cargo.toml -- --build "{{live_profile}}-p {{project}} {{impls}} --features pulsar_engine/link-plugins,{{impl_features}}" -- {{args}}

# Load every plugin library alone and all together (tools/load_tester).
[group('run')]
load-test *args: && (_start "release" "load_tester" ('"' + target_dir / "load-test/install" + '" ' + args))
    cargo run -p plugin_builder -- --release --out "{{target_dir}}/load-test/install" --with load_tester

# Load-test a multiplayer server with headless players: `just net-bots --bots 100 --out <folder>`.
[group('run')]
net-bots *args: && (_start "release" "net_bots" args)
    cargo build --release --locked -p net_bots {{server_impls}}

# Serve a world and the browser page to join it, at http://127.0.0.1:8788 (needs wasm-bindgen and LLVM).
[group('run')]
page-player *args: && (_start "debug" "page_player" args)
    cargo build --locked -p page_player {{server_impls}}

# Fly the editor's camera and measure it: `just editor-flight --project <dir> --out <dir>`.
[group('run')]
editor-flight *args: && (_start "release" "editor_flight" args)
    cargo build -p editor_flight -p {{project}} {{impls}} --release --features "pulsar_engine/link-plugins,{{impl_features}}"

# Run this repository's tests, as CI does (needs bash).
[group('test')]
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
[group('test')]
test-all:
    bash scripts/run-tests.sh --all

# Test one crate with the implementation libraries built to match.
[group('test')]
test-crate name *args: (_test-crate "" name args)

# The same in release.
[group('test')]
test-crate-release name *args: (_test-crate "--release" name args)

[private]
_test-crate profile name *args:
    cargo build {{profile}} -p {{name}} {{impls}} --features "{{impl_features}}" --lib
    cargo test {{profile}} -p {{name}} {{impls}} --features "{{impl_features}}" {{args}}

# What should pass before a release, as far as one machine can check it (needs cargo-audit).
[group('test')]
pre-release: fmt-check clippy arch test
    cargo metadata --locked --format-version 1 {{ if os_family() == "windows" { "> $null" } else { "> /dev/null" } }}
    cargo audit

# Compare interpreted and generated Rust, in debug and release.
[group('test')]
conformance:
    cargo test -p pulsar_script_conformance
    cargo test -p pulsar_script_conformance --release

# Build the render regression tool and the programs its cases run.
[group('test')]
[windows]
render-regress-build *cases:
    cargo build --release --locked -p render_regress {{impls}} --features "{{impl_features}}"
    $build = & "{{just_executable()}}" --justfile "{{justfile()}}" _start release render_regress exes {{cases}}; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; Invoke-Expression $build; exit $LASTEXITCODE

# Build the render regression tool and the programs its cases run.
[group('test')]
[unix]
render-regress-build *cases:
    cargo build --release --locked -p render_regress {{impls}} --features "{{impl_features}}"
    build="$("{{just_executable()}}" --justfile "{{justfile()}}" _start release render_regress exes {{cases}})" && eval "$build"

# Run the built render regression tool: `just render-regress run [cases]` (needs a GPU).
[group('test')]
render-regress *args: (_start "release" "render_regress" args)

# Check that generated Blueprint actors compile against the pinned crates.
[group('test')]
ci-drift-probe:
    cargo test -p pulsar_game --lib blueprint_codegen_drift

# Generate a whole game project and check that it compiles (slow).
[group('test')]
ci-drift-check:
    cargo test -p pulsar_game --test integration generated_project_compiles:: -- --ignored --nocapture

# Type-check the generated TypeScript declarations (needs Node).
[group('test')]
check-typescript-declarations:
    cargo test -p pulsar_script_ts --test tsc -- --ignored

# Lint this repository's crates, as CI does (needs bash).
[group('lint')]
clippy:
    bash scripts/clippy.sh

# Lint the submodules' crates too.
[group('lint')]
clippy-all:
    bash scripts/clippy.sh --all

# Lint, build or test one plugin as its own CI does: `just plugin-ci lint fog`.
[group('lint')]
plugin-ci task plugin:
    bash scripts/plugin-ci.sh {{task}} plugins/vendor/{{plugin}}

# Run the architecture gates (tools/repo_check).
[group('lint')]
arch *args:
    cargo repo-check arch {{args}}

# Check the style ratchet (needs Python 3).
[group('lint')]
style *args:
    {{python}} scripts/style-check.py {{args}}

# Format this repository's own crates.
[group('lint')]
fmt:
    cargo repo-check fmt --fix

# Fail on a formatting difference without changing files.
[group('lint')]
fmt-check:
    cargo repo-check fmt

# Check the spelling of code, comments and docs (needs typos).
[group('lint')]
spelling:
    typos

# Lint the GitHub Actions files (needs arbitre and shellcheck).
[group('lint')]
arbitre:
    arbitre

# Package a project as a standalone game: `just package <project> <out>`.
[group('package')]
package project out profile="shipping":
    cargo run -p pulsar_package --bin pulsar -- package --project "{{project}}" --out "{{out}}" --profile {{profile}}

# Build the editor's Linux release archive (Linux only: it builds in a container for glibc 2.28).
[group('package')]
[linux]
package-linux:
    CARGO_TARGET_DIR=target/linux-container scripts/in-linux-container scripts/package-release.sh --platform "linux-{{arch()}}" --out target/package

# Package the smoke-test project and run it headless, as CI does.
[group('package')]
package-smoke:
    cargo build -p pulsar_package {{impls}} --features "{{impl_features}}" --all-targets
    cargo test -p pulsar_package {{impls}} --features "{{impl_features}}" --test smoke -- --nocapture

# Fetch every submodule at its pinned commit.
[group('repository')]
submodule-init:
    git submodule update --init --recursive

# Fail unless every submodule pins a commit on its upstream main (needs bash).
[group('repository')]
check-submodule-pins:
    bash scripts/submodule-pins.sh check

# Show or move the release branches; only `--apply` pushes (needs bash).
[group('repository')]
release-branch *args:
    bash scripts/release-branch.sh {{args}}

# Show where the target directory's disk goes (needs PowerShell 7).
[group('repository')]
disk *args:
    pwsh -NoLogo -NoProfile -File scripts/target-disk.ps1 -ReportOnly {{args}}

# Remove old build files; a dry run until `--apply` (needs PowerShell 7).
[group('repository')]
clean-stale *args:
    pwsh -NoLogo -NoProfile -File scripts/target-disk.ps1 {{args}}

# A Nebula cluster's builder host and plugin manifests: build every plugin library and `pulsar_builder_host`
# into <out>, then write <out>/nebula/<plugin>.json for `nebula plugins add`. An agent runs with
# `--host <out>/pulsar_builder_host`. <flags> go to plugin_builder (`--release`, `--only pulsar.lights,..`).
[group('build')]
nebula-plugins out *flags:
    cargo run -p plugin_builder -- --no-host --out {{out}} --with pulsar_builder_host {{flags}}
    {{out}}/pulsar_builder_host --plugin-dir {{out}}/plugins/editor --manifest {{out}}/nebula
