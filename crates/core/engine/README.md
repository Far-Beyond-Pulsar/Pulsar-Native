# engine

The editor binary (package `pulsar_engine`): process setup, the startup graph, and creation of the GPUI application.

- Owns: `main`, the `InitGraph` (`src/init`) with its startup task files (`src/steps`), argument parsing, the GPU policy check, and URI scheme registration.
- Entry points: `main` in `src/main.rs`, the GPUI application setup in `src/startup.rs`; `init::InitGraph` and the `init_task!` macro.
- Layer: host. A host may depend on any layer (`architecture/layers.toml`).
- Must not depend on: nothing is forbidden here: this is the host that links the installed plugins and the optional tools.
- See: [`docs/public/docs/engine-dev/foundations/engine-lifecycle.md`](../../../docs/public/docs/engine-dev/foundations/engine-lifecycle.md).
