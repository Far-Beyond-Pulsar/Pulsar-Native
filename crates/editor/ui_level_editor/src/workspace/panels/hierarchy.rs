//! Hierarchy dock panel.

use crate::state::LevelEditorState;
use crate::ui::HierarchyPanel;
use engine_backend::subsystems::render::helio_renderer::HelioEditorMailbox;
use gpui::*;
use rust_i18n::t;
use std::sync::Arc;
use std::time::Instant;
use ui::{
    button::{Button, ButtonVariants as _},
    dock::{Panel, PanelEvent},
    h_flex,
    input::{InputEvent, InputState, TextInput},
    v_flex, ActiveTheme, Icon, IconName, Sizable,
};
use ui_common::{chrome, tokens};

/// Hierarchy Panel
///
/// Self-refreshing: a frame pump polls the world's change journals for what
/// the tree shows ([`HierarchyPanel::poll_changes`]) every platform frame and
/// notifies this view only when one of those changed. No other panel needs to
/// know this panel exists: scene mutations from any thread (UI commands, AI
/// tools, the render thread's click and box select) all land in the journals,
/// while writes the tree does not show (each frame of a gizmo drag) do not
/// wake it. While a game plays, what the game changes is shown four times a
/// second ([`HierarchyPanel::render_due`]).
pub struct HierarchyPanelWrapper {
    hierarchy: HierarchyPanel,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    mailbox: Option<HelioEditorMailbox>,
    focus_handle: FocusHandle,
    pump_started: bool,
    /// The field that searches the tree by name.
    search: Entity<InputState>,
    _search_subscription: Subscription,
    _language_subscription: Subscription,
}

impl HierarchyPanelWrapper {
    pub fn new(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        mailbox: Option<HelioEditorMailbox>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_hint()));
        let search_subscription = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).text().to_string();
                // Back in the whole tree, what was found stays in view.
                if text.trim().is_empty() {
                    crate::ui::hierarchy::reveal_selection(&mut this.state.write());
                }
                this.hierarchy.set_search(text);
                cx.notify();
            }
        });
        // A language change writes the theme global.
        let language_subscription =
            cx.observe_global_in::<ui::Theme>(window, |this, window, cx| {
                this.search.update(cx, |input, cx| {
                    input.set_placeholder(search_hint(), window, cx)
                });
            });
        Self {
            hierarchy: HierarchyPanel::new(),
            state,
            mailbox,
            focus_handle: cx.focus_handle(),
            pump_started: false,
            search,
            _search_subscription: search_subscription,
            _language_subscription: language_subscription,
        }
    }

    #[cfg(test)]
    pub(crate) fn search_input(&self) -> Entity<InputState> {
        self.search.clone()
    }

    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;

        crate::ui::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, _window, cx| {
            let state = this.state.clone();
            let state = state.read();
            if this.hierarchy.poll_changes(&state)
                && this
                    .hierarchy
                    .render_due(state.scene.is_play_mode(), Instant::now())
            {
                cx.notify();
            }
        });
    }
}

fn search_hint() -> String {
    t!("LevelEditor.Hierarchy.Search").to_string()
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
    fn render_content(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                let mailbox = self.mailbox.clone();
                move |_, _, _cx| {
                    use crate::commands::{execute_command, SceneCommand};
                    use crate::scene_edit::{ObjectType, SceneObjectData};

                    let transform =
                        crate::ui::hierarchy::editor_camera_spawn_transform(mailbox.as_ref());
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
                        .tooltip(tooltip())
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

        let tree = {
            let _scope = gpui::render_stats::scope("hierarchy panel: element build");
            self.hierarchy
                .render(
                    &state,
                    self.state.clone(),
                    self.mailbox.clone(),
                    wrapper_entity,
                    add_button,
                    cx,
                )
                .into_any_element()
        };
        let muted = cx.theme().muted_foreground;
        let search = chrome::stacked_header(cx)
            .child(
                TextInput::new(&self.search).small().cleanable().prefix(
                    Icon::new(IconName::Search)
                        .size(tokens::ICON_ROW)
                        .text_color(muted),
                ),
            )
            // Asked after the tree brought its rows up to date.
            .children(self.hierarchy.found_nothing().then(|| {
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("LevelEditor.Hierarchy.NoMatches").to_string())
            }));

        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .p_1()
            .child(search)
            .child(div().flex_1().min_h_0().child(tree))
    }
}

impl Panel for HierarchyPanelWrapper {
    fn panel_name(&self) -> &'static str {
        "hierarchy"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        t!("LevelEditor.Panels.Hierarchy")
            .to_string()
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "hierarchy_perf_tests.rs"]
mod perf_tests;
