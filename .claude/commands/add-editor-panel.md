# Add an Editor Panel

How to add UI to the Pulsar editor. First choose what it is; each has its own way in, and none is a line in `ui_core`.

| You are adding | Register | Example |
|---|---|---|
| a tool window (a viewer, an inspector) | a `PulsarWindow`, and an `EditorToolRegistration` for its status-bar button | `crates/editor/ui_scene_inspector` |
| an editor for a file type | a `plugin_manager::PluginEditorProvider`, from the plugin's `build` | `crates/editor/ui_core/src/builtin_editors.rs` (the Level Editor's own) |
| something inside the level editor (a create entry, a tool mode, an overlay, a section, a panel of a tool) | the types of `ui_level_editor::extend`, from the plugin's `build` | `plugins/vendor/fog/src/editor.rs`, `crates/editor/ui_level_editor/docs/adding-a-tool-mode.md` |

UI for one kind of object, or an optional feature, belongs to a plugin (`/add-plugin`): the kernel's editor crates may
not depend on it (`just arch`). Layout and conventions: `docs/public/docs/engine-dev/editor/ui-crates.md`. GPUI idioms: `/gpui-patterns`.

## Looks (read first)

Load `/design-system` before you draw anything. A panel is built from `ui_common::chrome` (toolbar, header, status bar,
banner, empty state) and takes its text and icon sizes from the rules there. `just arch` checks them.

## Async work, loading and logging (read first)

A panel must not start its own background work with a bare `cx.spawn` or
`std::thread::spawn`. Anything that loads, scans, builds or waits runs as an
editor task so it shows in the Tasks window with its own log and stall
diagnosis: `editor_task_queue::global().submit_async(..)`, or
`editor_task_queue::tracked(desc, future)` around work inside `cx.spawn`. Log
with `tracing` inside the task and call `ctx.set_phase(..)` per stage. Your
editor's creation (`create_editor` in the plugin or provider) is already run
inside a framework `scope` task, so its `tracing` output is captured to that
tab's task automatically; there is nothing to opt into. Full rules:
`docs/public/docs/engine-dev/foundations/editor-tasks.md`.

## Anatomy of a panel

A panel is a GPUI `Entity<T>` that implements:
- `Render`: draws the contents
- `EventEmitter<PanelEvent>`: lets the dock focus and close it
- `Focusable`
- `Panel` from `ui::dock`: its name (kept in saved layouts, so never change it), title and tab icon

```rust
use gpui::*;
use ui::{dock::{Panel, PanelEvent}, v_flex, ActiveTheme as _, IconName};
use ui_common::chrome;

pub struct MyPanel {
    focus_handle: FocusHandle,
}

impl MyPanel {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus_handle: cx.focus_handle() }
    }
}

impl EventEmitter<PanelEvent> for MyPanel {}

impl Focusable for MyPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for MyPanel {
    fn panel_name(&self) -> &'static str { "MyPanel" }
    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        "My Panel".into_any_element()
    }
    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::Cube)
    }
}

impl Render for MyPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(chrome::toolbar(cx).child(div().text_base().font_semibold().child("My Panel")))
            .child(chrome::empty_state(IconName::Cube, "Nothing here yet", "Say what to do next.", cx))
    }
}
```

## A tool window, step by step

1. **The crate:** `crates/editor/ui_my_tool` (members are globbed as `crates/editor/*`). Copy
   `ui_scene_inspector/Cargo.toml`; add the crate to `[workspace.dependencies]` in the root `Cargo.toml`.
2. **The window** (`src/window.rs`):

   ```rust
   #[window_manager::register_window]
   impl window_manager::PulsarWindow for MyToolWindow {
       type Params = ();
       fn window_name() -> &'static str { "MyToolWindow" }
       fn window_options(_: &()) -> gpui::WindowOptions {
           window_manager::default_window_options(1000.0, 700.0)
       }
       fn build(_: (), window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::Entity<Self> {
           let view = cx.new(|cx| MyToolView::new(window, cx));
           cx.new(|_| MyToolWindow { view })
       }
   }
   ```
3. **The button** in the status bar and the Tools menu (`src/lib.rs`):

   ```rust
   inventory::submit! {
       ui_common::editor_tools::EditorToolRegistration {
           origin: pulsar_plugins::engine_origin!(),
           id: "tool.my_tool",
           label: || "My Tool".to_string(),
           icon: ui::IconName::Database,
           order: 20,
           open: |_, cx| {
               use gpui::UpdateGlobal as _;
               window_manager::WindowRegistry::update_global(cx, |registry, cx| {
                   registry.open("MyToolWindow", cx)
               })
           },
           is_open: None,
           init: None,
       }
   }
   ```
4. **Link it:** a dependency in `crates/core/engine/Cargo.toml` and `use ui_my_tool as _;` in its `src/main.rs`, beside
   the other tools. Name it in the `tool` layer of `architecture/layers.toml`.

A plugin submits the same registration from its `build` with `p.add(..)` and `origin: p.origin()`, and needs no step 4.

## Verify

```bash
cargo check -p ui_my_tool -p pulsar_engine
cargo test -p ui_my_tool
just arch
```

Then open it in the editor. Commit and push only when the user asks.
