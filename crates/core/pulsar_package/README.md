# pulsar_package

Packages a project as a standalone game and provides the `pulsar` command-line tool.

- Owns: headless script compilation, level and prefab cooking, collecting the assets they use, writing `Content/game.pak` with its asset registry, building the game binary, and checking what ships for private keys and access tokens (`src/secrets.rs`).
- Entry points: `package(&PackageOptions)`; the `pulsar` binary (`pulsar package`, `pulsar build-scripts`).
- Layer: host. A host may depend on any layer (`architecture/layers.toml`).
- Must not depend on: nothing is forbidden here: this is a host that links every script language and plugin migration it needs.
- See: [`docs/public/docs/engine-dev/building/game-build.md`](../../../docs/public/docs/engine-dev/building/game-build.md), [`docs/public/docs/engine-dev/building/cook-reference-graph.md`](../../../docs/public/docs/engine-dev/building/cook-reference-graph.md).
