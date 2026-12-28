# ui

The UI framework, used by path from the root workspace.

| Folder | What it is |
|---|---|
| `wgpui/` | `gpui-ce` — community fork of Zed's GPU-accelerated UI framework |
| `wgpui-base/` | Behaviour and interaction foundations for GPUI applications (from gpui-kit); lives in this repository |
| `wgpui-component/` | `ui` + `ui-macros` — rich UI primitives built on GPUI |

`wgpui` and `wgpui-component` are submodules. A change is merged in their repository first, then the pin moves here
(`docs/public/docs/engine-dev/foundations/crates.md`, "Submodule pins").
