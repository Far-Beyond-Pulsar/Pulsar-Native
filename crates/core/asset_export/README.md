# asset_export

Writes a project's native assets as standard files (glTF binary, PNG), for use outside the engine.

- Owns: the `Exporter` registration (file type read, format name, extension, export function), the `SurfaceReader` registration (how one plugin describes a surface asset for another plugin's exporter) and the export task (`submit_export`), which writes the file in one step and never replaces one unless told to.
- Entry points: `exporters_for`, `export_to`, `submit_export`, `write_files` (a set of finished files, atomic each, none started when one is taken), `read_surface`.
- Workspace path dependencies (Cargo.toml): `editor_task_queue`, `engine_fs`, `plugin_editor_api`, `pulsar_plugins`.
- Layer: kernel. Formats arrive through plugin registrations; this crate names no asset kind and depends on no plugin (`architecture/layers.toml`, `just arch`).
