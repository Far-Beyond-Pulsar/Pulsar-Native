use super::*;

impl LevelEditorPanel {
    pub(in crate::ui::panel) fn on_open_high_res_screenshot(
        &mut self,
        _: &OpenHighResScreenshot,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::high_res_screenshot_window::HighResScreenshotWindow::open(
            self.shared_state.clone(),
            cx,
        );
    }

    pub(in crate::ui::panel) fn on_open_environment_config(
        &mut self,
        _: &OpenEnvironmentConfig,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::environment_config_window::EnvironmentConfigWindow::open(
            self.shared_state.clone(),
            cx,
        );
    }

    pub(in crate::ui::panel) fn on_toggle_grid(
        &mut self,
        _: &ToggleGrid,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state.write().editor.toggle_grid();
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_toggle_wireframe(
        &mut self,
        _: &ToggleWireframe,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_named_view("Wireframe", cx);
    }

    pub(in crate::ui::panel) fn on_toggle_bounds(
        &mut self,
        _: &ToggleBounds,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let mut state = self.shared_state.write();
            state.editor.show_bounds = !state.editor.show_bounds;
            state.scene.bump_revision(false);
        }
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_keep_play_changes(
        &mut self,
        _: &KeepPlayChanges,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state.write().scene.keep_play_changes();
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_toggle_isolation(
        &mut self,
        _: &ToggleIsolation,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::core::scene_edit::view_aids::toggle_isolation(&mut self.shared_state.write());
        self.notify_tool_views(cx);
    }

    /// Unlit is the renderer's albedo view.
    pub(in crate::ui::panel) fn on_toggle_lighting(
        &mut self,
        _: &ToggleLighting,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_named_view("Albedo Only", cx);
    }

    /// Switches between the lit image and the renderer's view called `name`.
    /// The renderer's features offer the views, so a build without one that
    /// draws it says so instead of doing nothing.
    fn toggle_named_view(&mut self, name: &str, cx: &mut Context<Self>) {
        let view = self.helio_mailbox.as_ref().and_then(|mailbox| {
            mailbox
                .viewport_debug_views()
                .into_iter()
                .find(|view| view.name == name)
        });
        let Some(view) = view else {
            tracing::warn!("The renderer offers no \"{name}\" view on this machine");
            return;
        };
        {
            let mut state = self.shared_state.write();
            let mode = if state.editor.viewport_debug_mode == view.debug_mode {
                0
            } else {
                view.debug_mode
            };
            state.set_view_mode(mode);
        }
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_toggle_realtime(
        &mut self,
        _: &ToggleRealtime,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let mut state = self.shared_state.write();
            state.editor.realtime_viewport = !state.editor.realtime_viewport;
        }
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_toggle_bloom(
        &mut self,
        _: &ToggleBloom,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let mut state = self.shared_state.write();
            state.editor.feature_bloom_enabled = !state.editor.feature_bloom_enabled;
        }
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_toggle_performance_overlay(
        &mut self,
        _: &TogglePerformanceOverlay,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .overlays
            .toggle_performance_overlay();
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_toggle_camera_mode_selector(
        &mut self,
        _: &ToggleCameraModeSelector,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .overlays
            .toggle_camera_mode_selector();
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_toggle_viewport_options(
        &mut self,
        _: &ToggleViewportOptions,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state.write().overlays.toggle_viewport_options();
        cx.notify();
    }
}
