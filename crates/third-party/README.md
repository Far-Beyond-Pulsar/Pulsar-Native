# third-party

Vendored smaller dependencies, all used by path.

| Folder | Purpose |
|---|---|
| `graphy/` | General graph data model and compiler infra |
| `toolbelt/` | Tool registry and macros (has its own workspace) |
| `psgc/` | Pulsar Shader Graph Compiler (has its own workspace) |
| `pulsar-config/` | High-performance config management |
| `symphonia-codec-vorbis/` | The published 0.5.5 of Symphonia's Vorbis decoder (MPL-2.0) with one fix: channel coupling is undone from the last step to the first. Patched in for `crates.io` by the root `Cargo.toml`. Remove it once a release has the fix; `a_surround_ogg_keeps_each_channel_to_itself` in `plugins/installed/tests/integration/sounds.rs` says whether one does. |

