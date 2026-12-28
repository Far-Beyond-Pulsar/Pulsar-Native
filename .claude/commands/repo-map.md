# Repo map

Where things are in Pulsar-Native and the repositories it pulls in. This skill only points to the documents that own
that knowledge; don't copy it here.

1. Read [`ARCHITECTURE.md`](../../docs/public/docs/engine-dev/architecture.md): the picture, the repositories and where each is mounted, the
   layers, and which crate owns each part.
2. Look up the crate or plugin in [`docs/public/docs/engine-dev/foundations/crates.md`](../../docs/public/docs/engine-dev/foundations/crates.md).
3. Look up the topic in [`docs/public/docs/engine-dev/index.md`](../../docs/public/docs/engine-dev/index.md) and read that document before changing code.

| You want to | Open |
|---|---|
| know what a generated game contains | `crates/core/pulsar_project/README.md` |
| know how a Blueprint becomes something that runs | `/blueprint-system` |
| add a node, a component, a plugin, a language, a panel | `/add-blueprint-node`, `/add-component`, `/add-plugin`, `/add-language`, `/add-editor-panel` |
| move a submodule or a pinned revision | `/bump-deps` |
| change the renderer or anything that draws | the `helio-architecture` skill, in `crates/renderer/helio/.agents/skills/` |
