# CI

| Workflow | When | What |
|---|---|---|
| `ci.yml` | PR (non-draft), push to `main`, nightly, manual | fmt (Pulsar-Native's own crates, `scripts/fmt-check.sh`), clippy + guards + nextest on **Linux**, packaging smoke test, and the gates: layers (`just arch`), no git dependency on Pulsar-Native, submodule pins on upstream main |
| `workflow-lint.yml` | PR, push to `main`, nightly, manual | workflow lint (`jactionlint` over workflows, actions and Dependabot config) |
| `live-edit.yml` | PRs that touch `tools/live_edit` or `source_changes` (drafts too), manual | clippy and tests of the live edit tool on Linux and Windows, on a small program of its own; a few minutes |
| `ci.yml` (`cross-platform`, smoke on macOS/Windows) | `main`, nightly, `gh workflow run CI -f full=true` | Windows/macOS compile check and packaging smoke test; never per PR |
| `security.yml` | PRs touching manifests; weekly | dependency review (needs the repo's Dependency graph enabled), `cargo audit` |
| `release.yml` | push to `main` with a version bump | full release gate, then `package-engine.yml`, signing, publishing (stays a draft without the Windows x64 editor) |
| `package-engine.yml` | called by `release.yml`; `gh workflow run "Package engine"` to try it | builds and packages the editor for every platform, and the relay (see "Release packages") |
| `pr-release-guard.yml` | PR | blocks `[FORCE-RELEASE]` commits |
| `plugin-release.yml` | called by each plugin repo's `release.yml` (push to its `main` with a version bump, or manual) | builds the plugin root with `--features dll` for linux x86_64, windows x86_64/arm64 and macos x86_64/arm64 and attaches the libraries and `sdk-versions.json` to the tag `v<version>`; written once here, called from the plugin repositories |
| `welcome.yml` | a first issue or PR | greets a new contributor |

Windows builds the release profile in `ci.yml` and `release.yml`: a debug `wgpui_dylib` passes the linker's
65535 export limit (LNK1189), and even `cargo check` links it, for the build scripts that do. The smoke job's
cargo steps each build, then run, one package selection that includes `scenedb_impl`, `profiling_impl` and
`pulsar_workspace_hack`: `cargo test` does not build the implementation libraries, and another selection
rebuilds the shared libraries under the same file names, which implementations built earlier cannot load into.

Cost rules: branch pushes do not run CI (the PR does); a new push cancels the
superseded PR run; docs-only changes and draft PRs skip CI; tests run on Linux
only; Windows/macOS minutes are spent on `main` and nightly. Tests that need a
GPU are excluded by `.config/nextest.toml` (`ci` profile). Run a full
cross-platform pass on a branch with `gh workflow run CI --ref <branch> -f full=true`.

Caches: `CARGO_INCREMENTAL=0` in every workflow; the Linux lane restores the Rust cache on every run but saves it only
from `main` and the nightly (`cache-save-if`), because a PR cache is not read by other branches and GitHub evicts
least-recently-used caches at 10 GB per repository. The cache action prunes artifacts the lockfile no longer
needs before it saves, so a cache does not grow across runs. Local target directories have no such step: see
`just clean-stale` and AGENTS.md, "Disk and target directories".

The Linux lane also runs `cargo run -p todo_check`. It scans Git-tracked
source and configuration files in this repository (not submodules) for TODO
comment markers without an issue reference, such as `#123` or a GitHub issue
URL. Existing unreferenced TODOs are reported too; they must be linked to
issues before this check can pass.

## Release versions

The engine version (`crates/core/engine/Cargo.toml`) has no suffix. Every version below 1.0.0 is an
alpha by policy, but it is released normally: a full release, the Latest release, the `:latest` image
and the normal Discord post. A suffix (`0.4.0-beta.1`) is only for a declared beta: `release.yml` then
publishes a pre-release that is not Latest, pushes no `:latest` image and posts a pre-release message.
The Hub and the update check follow Latest.

## Tests below 1.0.0

While the engine version (`crates/core/engine/Cargo.toml`) is 0.x.y, no tests but one run: `ci.yml` skips its
test steps (the SceneDB test gates, both nextest steps) and the packaging smoke test job, and
`release.yml` skips the unit tests. Formatting, clippy, the guards, the compile checks, the lockfile
check and the audit run and block as always, and `package-engine.yml` still checks that the packaged
editor loads. From 1.0.0 all of it runs, and the unit tests block a release.

One test runs already, in a job of its own (`plugin-costs`): `plugins/installed/tests/plugin_api_costs.rs`, which
fails when a call from one plugin to another allocates (`PLUGIN_SYSTEM.md`, "Using another plugin"). It builds the
plugins as a game links them, unoptimized, so it checks no times.

Clippy in `ci.yml` uses `release.yml`'s allow list (`-A warnings` and a few named lints), so warnings
are reported but do not fail the run; errors and deny-level lints do. `just clippy` still denies warnings,
for local use. So that new warnings in this repository's own crates are not hidden among the submodules',
`ci.yml` lints the libraries and binaries without `-A warnings` and counts the warnings of the crates
outside the submodules (`scripts/clippy-warning-count.ps1`, a table in the job summary). The step fails
when the count is above the number in `architecture/clippy-warnings.txt`, which may only go down (#2295).

The whole-workspace test build links only while `tools/workspace_hack` is current: see
`.agents/BUILD_LESSONS.md`, section 2.

## Release notes

The release body is the AI-written notes; if that job fails, the commit list since the previous tag if it
fits a release body; otherwise "Release notes coming soon." (edit the release afterwards). Missing notes
never stop a release.

`.github/scripts/generate_release_notes.py` checks each response (the compare or commits call, then
GitHub Models) before parsing it: a non-200 status, an empty body, a non-JSON content type or invalid
JSON fails the job with the request's name, the status, the content type and the first 300 characters
of the body.

## Release packages

The editor ships as one archive per platform: `pulsar_engine-windows-<arch>.zip`,
`pulsar_engine-macos-<arch>.app.zip` or `pulsar_engine-linux-<arch>.tar.gz`. The release has one
`SHA256SUMS` over every asset and one cosign signature of it (`SHA256SUMS.sig`). An archive holds the editor
with every plugin linked in, the shared libraries (`wgpui_dylib`, `ui_dylib`, `helio_dylib`,
`reflection_dylib`, `scenedb_api`, `profiling_api`), the implementation libraries (`profiling_impl`,
`scenedb_impl`), Rust's `std` for the target, `DirectML.dll` on Windows, and `manifest.json` (version,
target, commit, `entry`, and every file with its size and hash; what an installer checks and runs).

The layouts are chosen so that Hubs released before the packages still install them; keep them:

| Platform | Layout |
|---|---|
| Windows | one folder in the zip (old Hubs flatten it) |
| Linux | files at the top of the tar.gz (old Hubs do not flatten a tar) |
| macOS | `Pulsar.app` at the top of the zip, files in `Contents/MacOS`, `manifest.json` in `Contents/Resources`, paths relative to `Pulsar.app` |

An old Hub takes any asset whose name has its OS and architecture words when nothing else matches, so no
other asset may carry both: the relay is `pulsar-relay-{win-x64,gnu-x64,gnu-arm64,darwin-arm64}`.

`scripts/package-release.sh` is the one place that builds and lays out the package; a new shared library is
added to its list. `scripts/smoke-release.sh <archive>` unpacks it elsewhere and checks the editor loads.
Locally, for this machine, in Git Bash: `scripts/package-release.sh --platform windows-x86_64`. A release
requires Windows x64; Linux i686 and armv7 are experimental in the matrix. The editor is not released for 32-bit
Windows (games can still be built for it).

## Shared library releases

The shared UI, reflection, profiling, SceneDB and renderer libraries (`.agents/PLUGIN_SYSTEM.md`, "Shared
libraries") are released from the repository that owns each. Each repository's `sdk-release.yml` is a short
caller of one reusable workflow here, `.github/workflows/library-release.yml`: on a version bump of its `*_dylib`
crate it builds five platforms (Linux x86_64, Windows x86_64 and arm64, macOS x86_64 and arm64; wgpu's DX12 shader compiler has no 32-bit Windows build) and publishes, under the tag `shared-v<version>` (its own series, so the
repository's other releases never count as it):

- the library and, on Windows, its import library;
- `<package>-<platform>-sdk.tar.gz`: a Cargo SDK, the crates inside the library already compiled
  ([Cargo-SDK](https://github.com/Far-Beyond-Pulsar/Cargo-SDK), `cargo sdk`);
- `<package>-<platform>-manifest.json`: toolchain, source and the hash of `Cargo.lock` it was built with.

The SDK is cut from `sdk_roots` (`tools/sdk_roots`), the package that depends on all six libraries and on the
feature pin, so one build covers the chain. Helio sits on top of it: Helio's SDK holds every crate of the six.

Plugin builds fetch that SDK (`cargo sdk fetch`) and run `cargo build` under `cargo sdk exec`, so the
crates inside the libraries are served, not compiled. A plugin release first checks that every library has a
release (a different `Cargo.lock` only warns). The libraries release first, then the plugins and the engine.

The engine release and the nightly do **not** use the SDK: a served crate is matched by its Cargo hash, which
for a path dependency does not cover its source, so an SDK released before the current Helio pin (same version)
hands out old code. That broke the 2026-12-02 nightly (`helio-tasks` lacking new trait methods). macOS plugin
builds do not use it either (a stale `ui_dylib` failed their link, Pulsar-Native#2064). Windows and Linux plugin
releases still carry that risk until the SDK is matched to the source commits it was built from.

What makes the SDK match: Cargo derives a crate's file name hash from its source, features, dependencies, profile,
target, flags and compiler. Builds of one workspace give a crate different features depending on what else is in
the build, and under resolver 2 the copy a build script or proc-macro uses is unified apart from the copy the
target code uses. `tools/workspace_hack` (generated by `cargo run -p hack_gen`, checked with `--check`) lists
every crate inside the libraries with the union of its features, as a dependency and as a build dependency, per
platform; the engine, every plugin build and `sdk_roots` include it, so every build resolves the same hashes.
Regenerate it whenever a dependency of a library or plugin changes.

Measured (Windows x86_64, one plugin, empty target directory): 640 s without an SDK, 222 s with one
(`docs/benchmarks.md` in Cargo-SDK). The SDK of a platform is about 1 GB compressed; a release asset is limited
to 2 GiB, and the workflow fails above that.

The shared-library mechanism is verified on windows x86_64 only: the other five platforms' cargo config
(`prefer-dynamic`, rpath) and the native-library exports are untested until their runners pass.
