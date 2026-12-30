//! What a panel draws while it holds the read lock on the editor's state must
//! not lock that state again. parking_lot makes a new reader wait behind a
//! thread that waits to write, and that thread waits for the first reader, so
//! a second read on the same thread hangs the editor when a background worker
//! happens to write between the two.
//!
//! Each test draws with a writer already waiting. The writer gives up after
//! [`PATIENCE`], so a second read fails the test instead of hanging it.

use std::sync::Arc;
use std::time::Duration;

use engine_backend::ComponentInstance;
use gpui::{
    div, px, size, AnyElement, AppContext as _, Context, Entity, EventEmitter, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, Window,
};
use parking_lot::RwLock;

use crate::state::{CameraMode, LevelEditorState};
use crate::ui::properties::component_hierarchy::ComponentHierarchyPanel;
use crate::ui::toolbar::view_mode_dropdown::{ViewModeDropdown, ViewModeSelection};
use crate::ui::viewport::components::camera_selector::render_camera_selector;
use crate::ui::viewport::input_state::InputState;

const PATIENCE: Duration = Duration::from_secs(2);

type Draw = Box<
    dyn Fn(
        &LevelEditorState,
        Arc<RwLock<LevelEditorState>>,
        &mut Window,
        &mut Context<Host>,
    ) -> AnyElement,
>;

/// Draws one piece of a panel under the read lock, with a writer waiting.
struct Host {
    state: Arc<RwLock<LevelEditorState>>,
    draw: Draw,
    writer_got_in: Arc<parking_lot::Mutex<Vec<bool>>>,
}

impl EventEmitter<ui::dock::PanelEvent> for Host {}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state_arc = self.state.clone();
        let state = state_arc.read();
        let writer = editor_task_queue::spawn_named(
            editor_task_queue::ThreadSpec::new(
                "state lock writer",
                editor_task_queue::ThreadRole::Io,
            ),
            {
                let state = state_arc.clone();
                move || state.try_write_for(PATIENCE).is_some()
            },
        );
        // A waiting writer turns new readers away.
        while state_arc.try_read().is_some() {
            std::thread::yield_now();
        }
        let content = (self.draw)(&state, state_arc.clone(), window, cx);
        drop(state);
        self.writer_got_in.lock().push(writer.join().unwrap());
        div().size_full().child(content)
    }
}

fn assert_reads_once(state: LevelEditorState, cx: &mut TestAppContext, draw: Draw) {
    cx.update(ui::init);
    let writer_got_in = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let host = Host {
        state: Arc::new(RwLock::new(state)),
        draw,
        writer_got_in: writer_got_in.clone(),
    };
    cx.open_window(size(px(900.), px(600.)), move |_, _| host);
    cx.run_until_parked();
    let draws = writer_got_in.lock();
    assert!(!draws.is_empty(), "nothing was drawn");
    assert!(
        draws.iter().all(|got_in| *got_in),
        "the state was locked a second time while it was being drawn"
    );
}

#[gpui::test]
fn the_camera_selector_reads_the_state_once(cx: &mut TestAppContext) {
    let mut state = LevelEditorState::new();
    state.overlays.set_camera_mode_selector_collapsed(false);
    // Made in the first draw only: a new one asks for another draw, so one in each
    // draw would never end.
    let made = std::cell::OnceCell::new();
    assert_reads_once(
        state,
        cx,
        Box::new(move |state, state_arc, window, cx| {
            let (picker, canvas) = made.get_or_init(|| {
                let picker = ViewModeDropdown::new_state(window, cx, &[], ViewModeSelection::Lit);
                let canvas: Entity<ui::panel_canvas::PanelCanvasState> =
                    cx.new(|_| ui::panel_canvas::PanelCanvasState::new());
                (picker, canvas)
            });
            render_camera_selector(
                state,
                state_arc,
                CameraMode::Perspective,
                Arc::new(InputState::new()),
                picker,
                "Lit".into(),
                ui::panel_canvas::PanelRef::new(canvas, "camera-selector"),
                cx,
            )
            .into_any_element()
        }),
    );
}

#[gpui::test]
fn the_component_tree_reads_the_state_once(cx: &mut TestAppContext) {
    let component = |data| ComponentInstance {
        class_name: "TestComponent".to_string(),
        enabled: true,
        data,
    };
    let components = vec![
        component(serde_json::json!({})),
        component(serde_json::json!({ "__parent_index": 0 })),
    ];
    let mut state = LevelEditorState::new();
    state
        .hierarchy
        .expanded_components
        .insert(("object".to_string(), 0));
    assert_reads_once(
        state,
        cx,
        Box::new(move |state, state_arc, _, cx| {
            ComponentHierarchyPanel::new("object".to_string())
                .render(&components, state, state_arc, div().into_any_element(), cx)
                .into_any_element()
        }),
    );
}
