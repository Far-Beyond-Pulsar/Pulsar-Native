# Bump Dependency Chain

Get a change in another repository (Helio, a plugin, Graphy, SceneDB, Profiling) into Pulsar-Native.

Every one is a submodule: Helio at `crates/renderer/helio`, each plugin at `plugins/vendor/<dir>`, Graphy at
`crates/third-party/graphy`. Pulsar-Native uses them by path, so bumping one
means moving the submodule pin, not editing a `rev =`.

## The rule

Merge the dependency's PR first, then re-pin the submodule to a commit on the dependency's default
branch, then merge the Pulsar-Native PR. CI's "submodule pins are on upstream main" check
(`just check-submodule-pins`) fails otherwise; `.github/submodule-pin-exceptions.txt` lists the
rare allowed exceptions.

## After a Graphy change merges

```bash
git -C crates/third-party/graphy fetch origin main
git -C crates/third-party/graphy checkout origin/main
git add crates/third-party/graphy
```

The Blueprint plugin also names Graphy by git rev, in `plugins/vendor/blueprint_editor/Cargo.toml`
and `plugins/vendor/blueprint_editor/compiler/Cargo.toml`. Inside Pulsar-Native the `[patch]`
redirects them to the submodule, so they only matter for the plugin's own builds; when you change
them, change both to the same rev in a Plugin_Blueprints PR.

## After a Helio or plugin change merges

```bash
git -C plugins/vendor/<dir> fetch origin main          # or crates/renderer/helio
git -C plugins/vendor/<dir> checkout origin/main
git add plugins/vendor/<dir>
just check-submodule-pins
```

## After a Pulsar-Native change a plugin needs

Nothing to bump: plugins use Pulsar crates through `workspace = true` and build
inside this workspace. No manifest may take Pulsar-Native as a git source
(`just check-pulsar-native-git-deps`, #1662).

## Bumping SceneDB

SceneDB (`pulsar_scenedb`, `pulsar_scenedb_derive`, `scenedb_api`) is the submodule
`crates/external/scenedb`, and the workspace uses it by **path** (root `Cargo.toml`
`[workspace.dependencies]`, `[patch."https://github.com/Far-Beyond-Pulsar/SceneDB"]` and
`tools/workspace_hack/Cargo.toml`), as it does Profiling and Reflection. So the pin is the submodule's
commit. Two places still name a git rev, because **Helio** (a submodule with its own manifest) depends on
SceneDB by git: `crates/renderer/helio/Cargo.toml` (both crates) and
`crates/renderer/helio/crates/helio_dylib/Cargo.toml` (`scenedb_api`). The root patch redirects
that git source to the path, so those revs must equal the submodule's commit (Helio is a submodule, so
**commit it first**: Helio PR merged to Helio main, then re-pin the submodule, then the Pulsar-Native PR).

A generated game gets the same SceneDB: `pulsar_project` copies the engine's crates into the project and
writes its manifest from the engine's own (`docs/public/docs/engine-dev/building/game-build.md`). Nothing in the game tooling names a
SceneDB rev.

The old and new commits cannot coexist, so a SceneDB bump and the code it needs go in one
Pulsar-Native PR. Plugins carry no SceneDB pin. Merge order: SceneDB PR to SceneDB main (take the sha
after any squash) → Helio rev bump merged and re-pinned → move the `crates/external/scenedb`
submodule → Pulsar-Native PR.

```bash
git -C crates/external/scenedb rev-parse HEAD
grep -n 'rev = ' crates/renderer/helio/Cargo.toml crates/renderer/helio/crates/helio_dylib/Cargo.toml | grep -i scenedb   # same sha
```

## Bumping Pulsar-Profiling

The profiler's one home is the public Pulsar-Profiling repository (#1662): `profiling_api` (the shared
library; dependents name it `profiling`) and `profiling_impl` (loaded at run time). Pulsar-Native
has it as the submodule `crates/external/pulsar-profiling`, and the root `Cargo.toml`'s
`[patch."https://github.com/Far-Beyond-Pulsar/Pulsar-Profiling"]` points every copy at that
submodule. Helio, SceneDB and `reflection_dylib` name it by git without a `rev`, so there is no sha
to keep in step (their own lock files pin one). The repository also holds `pulsar_boundary`, patched the same way.

Merge order: Pulsar-Profiling PR to its main → submodule re-pinned and the Pulsar-Native PR merged.

```bash
grep -rn 'Pulsar-Profiling' --include=Cargo.toml Cargo.toml crates/renderer/helio/Cargo.toml
git -C crates/external/pulsar-profiling rev-parse HEAD
```

---

## Rules

1. **Take SHAs from git, never from memory** (`git rev-parse HEAD`, `git -C <submodule> rev-parse HEAD`).
2. **Don't remove the root `[patch]` sections.** They keep one copy of each shared crate in the graph.
3. **Order matters:** dependency PR merged → submodule re-pinned → Pulsar-Native PR merged.

## Verifying a rev exists

```bash
git -C crates/third-party/graphy cat-file -t <SHA>   # should print "commit"
```

## Common error: duplicate crate versions

```
note: there are multiple different versions of crate `graphy` in the dependency graph
```

See `/debug-compile-errors`. Start with:
```bash
grep -rn 'rev =' --include=Cargo.toml plugins/vendor
cargo tree -i graphy -e normal
```
