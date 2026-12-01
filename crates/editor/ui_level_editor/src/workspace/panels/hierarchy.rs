//! Hierarchy dock panel.

use crate::state::LevelEditorState;
use crate::ui::HierarchyPanel;
use engine_backend::services::gpu_renderer::GpuRenderer;
use gpui::*;
use rust_i18n::t;
use std::sync::Arc;
use ui::{
    button::{Button, ButtonVariants as _},
    dock::{Panel, PanelEvent},
    h_flex, v_flex, ActiveTheme, IconName, Sizable,
};

/// Hierarchy Panel
///
/// Self-refreshing: a frame pump polls the world's change journals for what
/// the tree shows ([`HierarchyPanel::poll_changes`]) every platform frame and
/// notifies this view only when one of those changed. No other panel needs to
/// know this panel exists: scene mutations from any thread (UI commands, AI
/// tools, the render thread's click and box select) all land in the journals,
/// while writes the tree does not show (each frame of a gizmo drag) do not
/// wake it.
pub struct HierarchyPanelWrapper {
    hierarchy: HierarchyPanel,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    gpu_engine: Arc<std::sync::Mutex<GpuRenderer>>,
    focus_handle: FocusHandle,
    pump_started: bool,
}

impl HierarchyPanelWrapper {
    pub fn new(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        gpu_engine: Arc<std::sync::Mutex<GpuRenderer>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            hierarchy: HierarchyPanel::new(),
            state,
            gpu_engine,
            focus_handle: cx.focus_handle(),
            pump_started: false,
        }
    }

    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;

        crate::ui::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, _window, cx| {
            let state = this.state.clone();
            if this.hierarchy.poll_changes(&state.read()) {
                cx.notify();
            }
        });
    }
}

impl EventEmitter<PanelEvent> for HierarchyPanelWrapper {}

ui_common::panel_boilerplate!(HierarchyPanelWrapper);

impl Render for HierarchyPanelWrapper {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(window, cx);
        ui_vr::panels::exportable(crate::ui::vr::HIERARCHY, content, window, cx)
    }
}

impl HierarchyPanelWrapper {
    fn render_content(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        gpui::render_stats::count("hierarchy panel: render");
        let _t = gpui::render_stats::scope("hierarchy panel: render");

        self.start_pump(_window, cx);

        let _state_scope = gpui::render_stats::scope("hierarchy panel: state read");
        let state = self.state.read();
        drop(_state_scope);

        let add_button = Button::new("add_object")
            .icon(IconName::Plus)
            .ghost()
            .xsmall()
            .tooltip(t!("LevelEditor.Hierarchy.AddObject"))
            .on_click({
                let state_clone = self.state.clone();
                let gpu_engine = self.gpu_engine.clone();
                move |_, _, _cx| {
                    use crate::commands::{execute_command, SceneCommand};
                    use crate::scene_edit::{ObjectType, SceneObjectData};

                    let transform =
                        crate::ui::hierarchy::editor_camera_spawn_transform(&gpu_engine);
                    let mut state = state_clone.write();
                    let new_object = SceneObjectData {
                        id: String::new(),
                        name: "New Object".to_string(),
                        object_type: ObjectType::Empty,
                        transform,
                        visible: true,
                        locked: false,
                        parent: None,
                        children: vec![],
                        scene_path: String::new(),
                        props: Default::default(),
                        component_instances: None,
                    };
                    execute_command(
                        &mut state,
                        SceneCommand::AddObject {
                            data: new_object,
                            parent_id: None,
                        },
                    );
                }
            })
            .into_any_element();
        // The plugins' quick-add buttons (a 2D sprite at the centre of the
        // view).
        let quick_adds = crate::extend::create_entries()
            .into_iter()
            .filter_map(|entry| {
                let (icon, tooltip) = entry.quick_add?;
                let state = self.state.clone();
                Some(
                    Button::new(SharedString::from(format!("quick_add_{}", entry.id)))
                        .icon(icon())
                        .ghost()
                        .xsmall()
                        .tooltip(tooltip)
                        .on_click(move |_, _, _cx| {
                            (entry.create)(&mut state.write());
                        })
                        .into_any_element(),
                )
            })
            .collect::<Vec<_>>();
        let add_button = h_flex()
            .gap_0p5()
            .child(add_button)
            .children(quick_adds)
            .into_any_element();

        let wrapper_entity = cx.entity().downgrade();

        v_flex().size_full().bg(cx.theme().sidebar).p_1().child({
            let _scope = gpui::render_stats::scope("hierarchy panel: element build");
            self.hierarchy.render(
                &state,
                self.state.clone(),
                self.gpu_engine.clone(),
                wrapper_entity,
                add_button,
                cx,
            )
        })
    }
}

impl Panel for HierarchyPanelWrapper {
    fn panel_name(&self) -> &'static str {
        "hierarchy"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        "Hierarchy".into_any_element()
    }
}

#[cfg(test)]
#[path = "hierarchy_perf_tests.rs"]
mod perf_tests;
