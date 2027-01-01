//! World Settings dock panel.

use crate::state::LevelEditorState;
use crate::ui::{WorldSettingsPanelImpl, WorldSettingsWatch};
use gpui::*;
use rust_i18n::t;
use std::sync::Arc;
use ui::{
    dock::{Panel, PanelEvent},
    v_flex, ActiveTheme,
};

/// Whether the panel stays as it is. While a game plays it rebuilds only for
/// the user's own edits: the game changes the world every frame, and a rebuild
/// of this panel rebuilds every view above it. It looks at the world again once
/// the editor is back in edit mode.
fn held(playing: bool, user_edited: bool) -> bool {
    playing && !user_edited
}

/// World Settings Panel (replaced Scene Browser)
pub struct WorldSettingsPanel {
    pub(crate) world_settings: WorldSettingsPanelImpl,
    focus_handle: FocusHandle,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    /// What the panel shows of the level, which edits anywhere (properties
    /// panel, undo) can change.
    watch: WorldSettingsWatch,
    /// The level's `edit_count` last looked at.
    seen_edits: u64,
    pump_started: bool,
    environment_only: bool,
}

impl WorldSettingsPanel {
    pub fn new(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let watch = WorldSettingsWatch::new(&state.read(), false);
        let seen_edits = state.read().scene.edit_count;
        Self {
            world_settings: WorldSettingsPanelImpl::new(state.clone(), window, cx),
            focus_handle: cx.focus_handle(),
            state,
            watch,
            seen_edits,
            pump_started: false,
            environment_only: false,
        }
    }

    pub(crate) fn new_environment_config(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let watch = WorldSettingsWatch::new(&state.read(), true);
        let mut panel = Self::new(state, window, cx);
        panel.watch = watch;
        panel.environment_only = true;
        panel
    }

    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;
        crate::ui::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, _window, cx| {
            let state = this.state.clone();
            let state = state.read();
            // The environment list walks the level; wait for a load to end.
            if state.editor_loading.snapshot().is_some() {
                return;
            }
            let edits = state.scene.edit_count;
            let user_edited = edits != this.seen_edits || this.watch.settings_edited(&state);
            if held(state.scene.is_play_mode(), user_edited) {
                return;
            }
            this.seen_edits = edits;
            let changed = this.watch.poll(&state);
            drop(state);
            if changed {
                cx.notify();
            }
        });
    }
}

impl EventEmitter<PanelEvent> for WorldSettingsPanel {}

ui_common::panel_boilerplate!(WorldSettingsPanel);

impl Render for WorldSettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.render_content(window, cx);
        ui_vr::panels::exportable(crate::ui::vr::WORLD_SETTINGS, content, window, cx)
    }
}

impl WorldSettingsPanel {
    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        gpui::render_stats::count("world settings panel: render");
        let _t = gpui::render_stats::scope("world settings panel: render");

        self.start_pump(window, cx);
        self.watch.poll(&self.state.read());

        v_flex()
            .size_full()
            .min_h_0()
            .bg(cx.theme().sidebar)
            .child(if self.environment_only {
                self.world_settings.render_environment_config(window, cx)
            } else {
                self.world_settings.render(window, cx).into_any_element()
            })
    }
}

impl Panel for WorldSettingsPanel {
    fn panel_name(&self) -> &'static str {
        "world_settings"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        t!("LevelEditor.Panels.World")
            .to_string()
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::held;

    #[test]
    fn a_playing_game_does_not_rebuild_the_panel() {
        assert!(held(true, false));
        assert!(!held(true, true), "the user's own edits show");
        assert!(!held(false, false), "edit mode follows every change");
    }
}
