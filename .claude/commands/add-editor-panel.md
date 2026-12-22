# Add an Editor Panel

How to add a new dockable panel to the Pulsar editor (e.g. a new tool window, inspector, or viewer).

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
`.agents/EDITOR_TASKS.md`.

## Anatomy of a panel

Each editor panel is a GPUI `Entity<T>` that implements:
- `Render` — draws the panel contents
- `EventEmitter<PanelEvent>` — lets the dock system focus/close it
- `Panel` trait from `ui::dock` — provides the panel name, title and tab icon

Panels live in `crates/editor/`. Each panel gets its own crate (e.g. `ui_log_viewer`, `ui_file_manager`).

---

## Step 1 — Create the crate

```bash
cd ~/Documents/GitHub/Pulsar-Native/crates/editor
cargo new --lib ui_my_panel
```

Edit `crates/editor/ui_my_panel/Cargo.toml`:
```toml
[package]
name = "ui_my_panel"
version = "0.1.0"
edition = "2021"

[dependencies]
gpui-ce   = { workspace = true }
ui        = { workspace = true }
ui_common = { workspace = true }
engine_state = { workspace = true }
tracing   = { workspace = true }
```

Add to workspace root `Cargo.toml`:
```toml
# [workspace] members already globs "crates/editor/*", so the new crate is a member as is.

# in [workspace.dependencies] (if other crates need it):
ui_my_panel = { path = "crates/editor/ui_my_panel" }
```

---

## Step 2 — Implement the panel struct

`crates/editor/ui_my_panel/src/lib.rs`:

```rust
use gpui::*;
use ui::{
    dock::{Panel, PanelEvent},
    h_flex, v_flex, ActiveTheme as _,
    IconName,
};

pub struct MyPanel {
    // your state fields
    focus_handle: FocusHandle,
}

impl MyPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
        }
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
        Some(IconName::Cube)        // pick any IconName variant
    }
}

impl Render for MyPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(/* your content */)
    }
}
```

---

## Step 3 — Register the panel in ui_core

`crates/editor/ui_core/Cargo.toml` — add the dep:
```toml
ui_my_panel = { workspace = true }
```

`crates/editor/ui_core/src/` — find where other panels are registered (look for `ui_log_viewer` or `ui_file_manager` registration patterns) and add:

```rust
use ui_my_panel::MyPanel;

// In the panel registration block:
workspace.add_panel(
    cx.new(|cx| MyPanel::new(window, cx)),
    DockPlacement::Right,  // or Left, Bottom, Center
    window,
    cx,
);
```

---

## Step 4 — GPUI patterns to know

### Triggering re-render
```rust
cx.notify();   // inside entity methods — marks entity dirty, schedules render
```

### Deferring updates (avoid BorrowMutError)
```rust
cx.defer(move |cx| {
    entity.update(cx, |panel, cx| { panel.field = value; cx.notify(); });
});
```

### Cross-entity references
Use `WeakEntity<T>` to hold non-owning references in closures:
```rust
let weak = cx.entity().downgrade();   // inside Context<Self>
// later:
if let Some(strong) = weak.upgrade() {
    strong.update(cx, |panel, cx| { ... });
}
```

### Accessing window inside cx.defer
```rust
let handle = window.window_handle();
cx.defer(move |cx| {
    let _ = cx.update_window(handle, |_, window, cx| {
        // use window here
    });
});
```

---

## Step 5 — Verify

```bash
cargo check -p ui_my_panel -p ui_core
```

Then run the tests (`cargo test -p ui_my_panel -p ui_core`) and open the panel in the editor.
Commit and push only when the user asks.
