# pulsar_script_module

The script module format, without the virtual machine that runs it.

- Owns: `Module` and its JSON and binary encodings, `Type`, the instructions, the verifier, and the verify, link and script errors.
- Entry points: `Module`, `verify`. `pulsar_script_vm` re-exports them; use them from there unless linking SceneDB is a problem.
- Workspace path dependencies (Cargo.toml): none.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: SceneDB or any other shared library. Build scripts use this crate (`pulsar_script_conformance`), and Cargo would build the library a second time for them, over the first copy.
- See: [`.agents/SCRIPT_LANGUAGES.md`](../../../.agents/SCRIPT_LANGUAGES.md).
