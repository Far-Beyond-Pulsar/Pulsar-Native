use super::*;

impl LevelEditorPanel {
    pub(in crate::ui::panel) fn on_play_scene(
        &mut self,
        _: &PlayScene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        begin_pie(
            self.shared_state.clone(),
            self.current_editor_camera_state(),
            window,
            cx,
        );
        self.sync_gizmo_to_helio();
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_stop_scene(
        &mut self,
        _: &StopScene,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A game Play started in a window of its own.
        if engine_state::playback::playback().get().game_running {
            crate::play_build::stop_game();
        }
        end_pie(self.shared_state.clone());
        self.sync_gizmo_to_helio();
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_perspective_view(
        &mut self,
        _: &PerspectiveView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .editor
            .set_camera_mode(CameraMode::Perspective);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_orthographic_view(
        &mut self,
        _: &OrthographicView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .editor
            .set_camera_mode(CameraMode::Orthographic);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_top_view(
        &mut self,
        _: &TopView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .editor
            .set_camera_mode(CameraMode::Top);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_front_view(
        &mut self,
        _: &FrontView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .editor
            .set_camera_mode(CameraMode::Front);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_side_view(
        &mut self,
        _: &SideView,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .editor
            .set_camera_mode(CameraMode::Side);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_save_scene(
        &mut self,
        _: &SaveScene,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Runs in the background; the editor stays responsive.
        crate::ui::save::save_or_ask(
            self.shared_state.clone(),
            self.current_editor_camera_state(),
            window,
            cx,
        );
    }

    pub(in crate::ui::panel) fn on_save_scene_as(
        &mut self,
        _: &SaveSceneAs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::save::save_as(
            self.shared_state.clone(),
            self.current_editor_camera_state(),
            window,
            cx,
        );
    }
}
