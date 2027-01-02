# Contributing to Pulsar-Native

Community, discussions and the wider contribution process:
[Community](https://github.com/Far-Beyond-Pulsar/Community).

This file covers what you need in the tree itself.

## Get the code

Plugins, Helio and several dependencies are git submodules, and cargo cannot
load the workspace without them:

```
git clone --recursive <repo-url>
# or, in an existing clone:
just submodule-init
```

Install [just](https://github.com/casey/just). The Rust toolchain is pinned in
`rust-toolchain.toml`. On Linux, `scripts/install-linux-deps` installs the
system packages (written for Ubuntu 24.04).

To compile faster with sccache, and to free disk space, see
`docs/public/docs/engine-dev/building-from-source.md`. Before you add a
dependency, read `docs/public/docs/engine-dev/building/dependencies.md`.

## The `just` gates

| Command | What it does |
|---|---|
| `just check` | `cargo check` |
| `just build` | build `pulsar_engine` |
| `just test` | this repository's tests, as CI runs them; `just test-all` adds the submodules' |
| `just clippy` | lint this repository's crates, as CI does; `just clippy-all` adds the submodules' |
| `just arch` | layer gate: core and editor depend on no plugin or tool and name no kind beyond `architecture/kind-names.txt`; file access; plugins use each other only through contracts they require, and never by name in a frame (`docs/public/docs/engine-dev/foundations/plugin-system.md`, "Using another plugin"); a game has every file its crates embed (`Cargo.toml`, `sdk-files`); editor panels follow the design system (`.claude/commands/design-system.md`); shaders read buffers as Rust lays them out (`architecture/shader-rows.txt`) |
| `just check-submodule-pins` | every submodule is pinned to a commit on its upstream main |
| `just fmt-check` | check formatting in Pulsar-Native's own crates, excluding submodules |
| `just fmt` | apply the same formatting changes |
| `just style` | check the style baseline (`--report` for totals) |
| `just spelling` | check spelling, as CI does (needs [typos](https://github.com/crate-ci/typos)) |

Run `just --list` for the rest. CI also runs `scripts/fmt-check.sh` (rustfmt)
and `todo_check` (TODOs need an issue reference).

### Git hooks (optional)

[hk](https://hk.jdx.dev) can run some of the gates from Git hooks (`hk.pkl`):
`just fmt-check` before a commit that changes Rust, and `just arbitre` (when the
push changes `.github/`) and `just spelling` before a push. With `hk`, `just`,
`typos`, [arbitre](https://github.com/jdx/arbitre) and `shellcheck` installed,
run `hk install` once in your clone.

### Checks on Windows

`just` runs every recipe with PowerShell 7 on Windows, so install it (`pwsh`)
along with `just`:

```
winget install Casey.Just Microsoft.PowerShell
```

Beyond that, `just fmt-check`, `just fmt` and `just arch` need only Git and the
pinned Rust toolchain. They run `tools/repo_check` (`cargo repo-check`), which builds
in seconds and needs no engine dependency. `just style` needs Python 3.

## Branches

Branch from `main` and merge into `main`. It is the development branch, and the
nightly is built from it.

- `staging` is the version being tested. It is cut from `main` about once a week
  and takes only fixes.
- `prod` is the released version. It moves to a tested `staging`, and the tag
  `v<version>` on it publishes the release.

A fix made on `staging` or `prod` is merged back into `main` with a merge
commit, not a squash: the next cut is refused until it is there.
`just release-branch` moves the branches. Details: "Release branches" in
`docs/public/docs/engine-dev/building/ci.md`.

## Submodule merge order

Merge dependency-first. A Pulsar-Native PR must never pin a dependency
commit that is not on that dependency's main:

1. merge the dependency PR into its repository's main;
2. re-pin the submodule here to that main commit;
3. merge the Pulsar-Native PR.

A fix for `staging` or `prod` may instead pin a `release/<version>` branch of the
dependency that holds only the fix, made after the fix is in its main.

Details: "Submodule pins" in `docs/public/docs/engine-dev/foundations/crates.md`.
Plugin checks and the shared CI actions are in
`docs/public/docs/engine-dev/building/ci.md`.

## Where things live

- `AGENTS.md`: project overview and index of the docs.
- `docs/`: the engine documentation, a submodule of the docs repository; start at
  `docs/public/docs/engine-dev/index.md`.
  `docs/public/docs/engine-dev/foundations/crates.md` is the crate layout, `docs/public/docs/engine-dev/building/ci.md` the CI rules.
- `crates/README.md`: map of `crates/`. `architecture/`: layer gate data.
- `docs/`: standalone notes. `diagrams/`: drawio sources.

## `scripts/` and `tools/`

- `scripts/`: shell scripts for CI and setup, among them `fmt-check.sh` (rustfmt over
  non-submodule crates), `submodule-pins.sh` (the pin check),
  `install-linux-deps`, `sync-revs` (update `rev` pins in
  `Cargo.toml` to submodule HEADs) and `bootstrap` (deprecated).
- `tools/`: developer utilities that are not part of the build. Among the Rust tools
  are `todo_check` (the CI TODO check), `repo_check` (the layer, file access and
  format checks, run as `cargo repo-check`) and `set-logo` (run as `cargo set-logo
  <png>`). `plugin_builder`, `hot_reload`, `live_edit`, `net_bots` and
  `render_regress` are described in the engine documentation (`docs/public/docs/engine-dev/`). There are also
  PowerShell and shell helpers: `bump-plugins.ps1`, `setup/init_mac.sh`.
  `just pre-release` runs the checks to pass before a release.

## Configuration files

The tracked `.env` holds only the public GitHub OAuth client ID; see
`.env.example`. The editor takes only the sign-in settings listed there from a
`.env` file; set other variables in your shell. Do not add secrets to it.

## Conventions (enforced as a ratchet)

`just style` measures these and fails when
a file gets worse than `architecture/style-baseline.json` (shrink-only, like
`just arch`); fix existing violations and run `just style --update` to lock the
gain in. The rules, the limits and how to fix each are in
`architecture/STYLE.md`.

- functions at most 100 lines, files at most 600 (tests 1500); `lib.rs` and
  `mod.rs` should hold only `mod` lines, docs and `pub use` (not gated yet);
- no issue or phase references in comments (`Phase`, `P3`, `#1234`); that
  context belongs in commits and pull requests. A TODO is
  `TODO(#NNNN): what and why`;
- no `println!` in libraries (use `tracing`); no `Result<_, String>` in
  public APIs (use a `thiserror` type or `anyhow`);
- no bare `.unwrap()` in non-test code: use `?` or `expect("why this cannot fail")`;
- prefer `foo.rs` plus `foo/` over `foo/mod.rs` for new modules.
