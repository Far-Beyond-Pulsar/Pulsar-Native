//! World Settings dock panel.

use crate::state::LevelEditorState;
use crate::ui::WorldSettingsPanelImpl;
use engine_backend::scene::level_streaming::StreamingSettings;
use gpui::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui::{
    dock::{Panel, PanelEvent},
    v_flex, ActiveTheme,
};

/// How often the panel rebuilds for changes to the world while a game plays.
/// A running game changes the world every frame, and a rebuild of this panel
/// rebuilds every view above it.
const PLAY_REFRESH: Duration = Duration::from_millis(250);

/// Whether a changed world is shown now.
fn refresh_due(playing: bool, since_rendered: Duration) -> bool {
    !playing || since_rendered >= PLAY_REFRESH
}

/// World Settings Panel (replaced Scene Browser)
pub struct WorldSettingsPanel {
    pub(crate) world_settings: WorldSettingsPanelImpl,
    focus_handle: FocusHandle,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    /// World revision last painted: the Sky section shows a component of the
    /// world, which edits anywhere (properties panel, undo) can change.
    last_revision: u64,
    /// The sizes the engine picked, as last painted: a worker finds them.
    last_picked: Option<StreamingSettings>,
    rendered_at: Instant,
    pump_started: bool,
    environment_only: bool,
}

impl WorldSettingsPanel {
    pub fn new(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let last_revision = state.read().scene.world_revision();
        Self {
            world_settings: WorldSettingsPanelImpl::new(state.clone(), window, cx),
            focus_handle: cx.focus_handle(),
            state,
            last_revision,
            last_picked: None,
            rendered_at: Instant::now(),
            pump_started: false,
            environment_only: false,
        }
    }

    pub(crate) fn new_environment_config(
        state: Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self::new(state, window, cx);
        panel.environment_only = true;
        panel
    }

    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;
        crate::ui::frame_pump::spawn_frame_pump(&cx.entity(), window, |this, window, cx| {
            let state = this.state.read();
            // The environment list walks the level; wait for a load to end.
            if state.editor_loading.snapshot().is_some() {
                return;
            }
            let revision = state.scene.world_revision();
            let playing = state.play.pie.active;
            let picked = state.scene.picked_sizes();
            drop(state);
            if picked != this.last_picked {
                this.last_picked = picked;
                this.world_settings.show_picked(window, cx);
                cx.notify();
            }
            // Not taken until it is due: the next poll sees it again.
            if revision != this.last_revision && refresh_due(playing, this.rendered_at.elapsed()) {
                this.last_revision = revision;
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
        self.last_revision = self.state.read().scene.world_revision();
        self.rendered_at = Instant::now();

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
        "World".into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{refresh_due, PLAY_REFRESH};
    use std::time::Duration;

    #[test]
    fn a_playing_game_does_not_rebuild_the_panel_every_frame() {
        let frame = Duration::from_millis(16);
        assert!(refresh_due(false, frame), "edits show at once");
        assert!(!refresh_due(true, frame));
        assert!(refresh_due(true, PLAY_REFRESH));
    }
}
