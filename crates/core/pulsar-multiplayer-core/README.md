# pulsar-multiplayer-core

Shared protocol types, session model and transport abstractions for multiplayer collaboration.

- Owns: the session message protocol, authentication, replication, the session and participant model, and the transport channel trait.
- Entry points: the `prelude` module (`SessionMessage`, `SessionChannel`, `Replicator`, `SessionAuth`, `Role`, `SessionInfo`).
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: plugins, tools or host crates.
- See: [`docs/public/docs/engine-dev/foundations/filesystem.md`](../../../docs/public/docs/engine-dev/foundations/filesystem.md) (the peer-to-peer provider).
