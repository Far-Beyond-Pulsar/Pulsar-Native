# pulsar_package

Packages a project as a standalone game and provides the `pulsar` command-line tool.

- Owns: headless script compilation, level and prefab cooking, collecting the assets they use, writing `Content/game.pak` with its asset registry, and building the game binary.
- Entry points: `package(&PackageOptions)`; the `pulsar` binary (`pulsar package`, `pulsar build-scripts`).
- Layer: host. A host may depend on any layer (`architecture/layers.toml`).
- Must not depend on: nothing is forbidden here: this is a host that links every script language and plugin migration it needs.
- See: [`.agents/QUICK_BUILD_PLAN.md`](../../../.agents/QUICK_BUILD_PLAN.md), [`.agents/COOK_GRAPH_PLAN.md`](../../../.agents/COOK_GRAPH_PLAN.md).
