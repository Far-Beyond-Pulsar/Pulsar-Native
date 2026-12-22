# pulsar_library_image

Reads a Windows library (a Portable Executable image) from its bytes: what it imports, what it exports, and which of its imports another build of the engine's shared libraries does not have. The operating system says only "procedure not found" there.

- Owns: the PE import and export reader, `diagnose` (missing libraries and symbols) and `crate_of` (the crate a mangled symbol names).
- Used by: `plugin_manager` (a plugin library that will not load) and `engine_backend`'s Play-in-Editor host (a game library that will not load). Each finds the files the way its loader does and words its own message.
- Workspace path dependencies, plus SceneDB (Cargo.toml): none.
- Layer: kernel. It may depend on kernel and foundation crates only, dev dependencies included, never on a plugin, tool or host crate (`architecture/layers.toml`, `just arch`).
- Must not depend on: the disk (callers pass bytes), plugins, tools or host crates.
