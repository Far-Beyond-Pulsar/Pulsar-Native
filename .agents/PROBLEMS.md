# Problems panel and findings

The Problems panel (`crates/editor/ui_problems`, the bottom drawer and its
pop-out window) lists code diagnostics and **findings**: actionable facts about
performance, the project and the editor. Model and store:
`crates/core/pulsar_findings`.

## What the panel shows

- **Tabs:** Code, Performance, Project, Editor. Each tab shows a count coloured
  by its worst item, ignoring dismissed findings.
- **One line per item, grouped:** code is grouped by file and findings by their
  `subject`, worst group first. Groups collapse; searching opens every group.
  Only the open row shows more: its explanation, its location, its actions and
  Dismiss. An open code row also shows the file around the problem and its
  quick fixes.
- **Header, one line:** the tabs, a severity filter, an active source filter
  (from the language server footer), search, and **Dismissed** (shown only when
  something is dismissed).
- **Dismiss:** a finding the project accepts as a trade-off can be dismissed.
  Dismissals are kept in `<project>/.pulsar/dismissed_findings.txt`, one item id
  per line, and the Dismissed view restores them. Code diagnostics are fixed,
  not dismissed.
- **Footer:** the error and warning counts cover every tab.

Keep the panel quiet. A finding is something a person can act on, so it says
what to do (in `detail` and `actions`). A condition that comes and goes from
frame to frame is debounced by its producer and never listed as it flickers.

## Publishing findings

```rust
pulsar_findings::publish("My source", vec![
    Finding::new("stable-key", Category::Performance, Severity::Warning, "One-line title")
        .detail("Why it matters and what to change.")
        .subject("Group heading")
        .metric("2.1 ms")
        .action("Open Streaming settings", Action::OpenSettings {
            window: SettingsWindow::Project,
            page: Some("Streaming".into()),
        }),
]);
```

- A source publishes its **complete** set every time. Publishing an empty set
  removes the source, and an unchanged republish is free.
- Use one source name per instance (`"Label#instance"`). The panel identifies
  items by `label|key`, so two instances' identical findings are listed once,
  and a dismissal survives a restart.
- `key` must be stable: derive it from what the finding is about, never from a
  count. The renderer strips digits from its warning titles to build keys.
- `Action::OpenFile` opens through the panel's navigation event.
  `OpenSettings` and `OpenWindow` (by registered window name) are carried out
  by `ui_core` (`construction.rs`, `run_finding_action`).
- `Action::Run(Callback)` is for what only the publisher can do: the panel calls
  it on the UI thread, and it only sends a request (on a channel) to whoever
  published it. The callback's id must say everything it does.

### Who publishes today

| Source | Where | What |
|---|---|---|
| Renderer | `engine_backend/src/services/renderer_findings.rs`, from `GpuRenderer::publish_details` | Every `WARNING:` line a render pass reports in `RenderPass::diagnostics` (Performance), debounced. The GPU frame staying over its frame budget, naming the most expensive pass (Performance). GPU pass stepping (`gpu_pass_stepping`) left on, listed exactly while it is on, with an action that opens the Rendering settings (Performance). A pipeline that does not build, and a rejected shader edit (Project) |
| Scene pools | `engine_backend::services::render_runtimes::replaced_pools` | Old buffers of a scene pool that are still held 5 s after it grew (Performance): the pool, how many and how much memory. Gone when they are released (`.agents/VRAM.md`, "Replaced buffers") |
| Streaming | `ui_core/src/app/findings/performance.rs` | Textures drawn below full detail to fit the texture VRAM budget. An asset cache that keeps rebuilding what it evicted. An asset that takes more memory to load than the whole Load Budget (`streaming.load_budget_mb`) |
| Texture slots | `helio_component/src/texture_slots.rs`, a `FindingSource` with the engine's origin, collected about once a second | A scene's texture table at 90 percent (Warning) and each image that got no slot (Error, subject the image, with its attempts): the count is kept as binds are refused (no log per attempt; one log line when the table becomes full), the last 8 images are named |
| Renderer device | `ui_core/src/app/findings/device.rs` | Hardware Ray Queries on in the editor's device settings and off in the project's, or the other way round (Project): the editor and a build then light interiors differently (`.agents/SETTINGS.md`) |
| Unreadable textures | `helio_component/src/texture_failures.rs`, a `FindingSource` | A texture file that could not be read (Project, Error): the file, the loader's reason and the materials that sample it (`note_user`). Listed until the file loads |
| Texture settings | `helio_component/src/texture_groups.rs`, a `FindingSource` | The project's texture override file could not be read, so it is not used: the file and the reason |
| Build, Game | `ui_build/src/findings.rs` | A build that failed; a game that did not start or crashed (Project) |
| Live edits | `ui_live_edit/src/button.rs` | What `just live` could not patch into the running editor |
| Plugins | `ui_core/src/app/findings/project.rs` | The project's plugin resolution problems and the plugin catalog's problems |
| Editor tasks | `ui_core/src/app/findings/editor.rs` | Stalled tasks, recent failed tasks, UI freezes and slow UI work |
| Blueprint event nodes | `blueprint_editor_plugin` (`features/events/retarget.rs`), one source per open graph canvas | A family node whose action (Error) or component (Warning) is gone (Project), with Show node and Retarget actions. Listed only while the class is open |
| Virtual geometry | `meshes_component::virtual_geometry_host` | A mesh whose virtual geometry could not be built (Performance) |
| Mesh and foliage settings | `meshes_component::settings_findings`, `foliage_component::settings_findings` | Settings that contradict each other (Project): Mesh Impostors off with a hand-over chosen, Clade or Full Trees Up Close off while a foliage layer asks for it, a thinning or occlusion setting that reaches nothing. Published when the settings change |
| Mesh LOD | `meshes_component::lod_findings` | An authored LOD level that cannot be drawn over its mesh (Project): its materials are not the mesh's and the section counts differ (`.agents/LOD.md`). Checked when a level mesh becomes resident or a LOD or mesh component changes |
| Small meshes on virtual geometry | `meshes_component::small_vg_findings` (mesh objects) and `foliage_component::small_vg_findings` (stored layers with Virtual Geometry on) | Many small meshes drawn as virtual geometry, which costs more than impostors (Performance). Limits and their reasoning: `helio_mesh_api::vg_cost` |
| Old mesh files | `meshes_component::old_mesh_files` | 256 MiB or more of loaded `.mesh` files in a format that cannot be mapped and whose converted geometry could not be kept in the project's cache either, so they are held in memory (Performance). Its action rewrites them on the asset preparation thread; nothing is rewritten without it |
| Clade | `meshes_component::clade_store` (`report_derivation`) | A mesh whose derived Clade was refused (Project, Error): the plant source derived from the mesh could not be made, or its cook did not match the mesh at the fidelity gate's cameras. The detail carries the gate's numbers and the stage that lost the picture. Nothing is stored in its place; listed until that mesh derives, and said again in a later session from the stamp beside the derived source |
| Material import | `materials_graph_editor` (`unstated_sidedness`), one source per imported FBX or OBJ | A material whose name says double sided although its format states no sidedness, so it is drawn one-sided (Project). Published by each import and re-import; gone once the graph says `double_sided`, and until the next import after a restart |
| A plugin's own check | `pulsar_findings::FindingSource { origin, id, label, collect }` from its root `build` | Whatever the plugin knows. The editor runs `collect` on a worker about once a second while the plugin is enabled |

A render pass that wants to report something only needs a `WARNING:` line in
its `diagnostics()`. Each line of a pass's text counts, so a pass can report
statistics and warnings together. A plugin's non-render check is a
`FindingSource`.
