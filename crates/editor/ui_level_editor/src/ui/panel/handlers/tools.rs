use super::*;
use ui::ContextModal as _;

impl LevelEditorPanel {
    /// Redraw the views that show the transform tool: the toolbar and the
    /// viewport's options bar. Notifying this panel instead would rebuild the
    /// whole editor for a tool switch.
    pub(in crate::ui::panel) fn notify_tool_views(&self, cx: &mut Context<Self>) {
        self.toolbar.update(cx, |_, cx| cx.notify());
        if let Some(viewport) = self.viewport_panel.as_ref().and_then(|v| v.upgrade()) {
            viewport.update(cx, |_, cx| cx.notify());
        }
    }

    pub(in crate::ui::panel) fn on_set_transform_snap(
        &mut self,
        action: &toolbar::SetTransformSnap,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut state = self.shared_state.write();
        let target = match action.0 {
            0 => &mut state.editor.location_snap,
            1 => &mut state.editor.rotation_snap,
            _ => &mut state.editor.scale_snap,
        };
        // Zero turns the snap off.
        if action.1.is_finite() && action.1 >= 0.0 {
            *target = action.1;
        }
        let (location, rotation, scale) = (
            state.editor.location_snap,
            state.editor.rotation_snap,
            state.editor.scale_snap,
        );
        if let Some(mailbox) = &self.helio_mailbox {
            let (location, rotation, scale) = state.editor.gizmo_snaps();
            mailbox.set_gizmo_snap_settings(location, rotation, scale);
        }
        drop(state);
        let key = match action.0 {
            0 => "location_snap",
            1 => "rotation_snap",
            _ => "scale_snap",
        };
        let value = match action.0 {
            0 => location,
            1 => rotation,
            _ => scale,
        };
        if let Err(error) = engine_state::GlobalSettings::new().set_and_save(
            "viewport",
            key,
            engine_state::ConfigValue::Float(value as f64),
        ) {
            tracing::warn!(%error, "Could not persist viewport snap setting");
        }
        cx.notify();
    }

    /// Whether a key typed now is for the level editor: its focus, no text
    /// field, and the camera not being flown.
    pub(in crate::ui::panel) fn has_editor_keys(&self, window: &mut Window, cx: &mut App) -> bool {
        self.focus_handle.contains_focused(window, cx)
            // A search or property field is a child of this panel: its
            // letters are text.
            && !window.has_focused_input(cx)
            && !self
                .viewport_panel
                .as_ref()
                .and_then(|panel| panel.upgrade())
                .is_some_and(|panel| panel.read(cx).is_camera_navigating())
    }

    /// The camera for a tool mode: the primary viewport's.
    fn tool_camera(&self, cx: &App) -> crate::tool_modes::CameraFrame {
        self.viewport_panel
            .as_ref()
            .and_then(|panel| panel.upgrade())
            .map(|panel| panel.read(cx).tool_camera())
            .unwrap_or_default()
    }

    /// Offer a key to the active tool mode; whether it consumed it.
    pub(in crate::ui::panel) fn mode_takes_key(
        &mut self,
        key: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let camera = self.tool_camera(cx);
        let consumed = crate::tool_modes::ToolModeDispatcher::dispatch_key(
            &mut self.shared_state.write(),
            &self.gpu_engine,
            key,
            camera,
        );
        self.after_mode_took(consumed, cx)
    }

    /// Offer an editor command to the active tool mode; whether it consumed it.
    pub(in crate::ui::panel) fn mode_takes_command(
        &mut self,
        command: crate::tool_modes::EditorCommand,
        cx: &mut Context<Self>,
    ) -> bool {
        let camera = self.tool_camera(cx);
        let consumed = crate::tool_modes::ToolModeDispatcher::dispatch_command(
            &mut self.shared_state.write(),
            &self.gpu_engine,
            command,
            camera,
        );
        self.after_mode_took(consumed, cx)
    }

    /// A key of the selected mode, by its binding. A text field or camera
    /// navigation keeps the key, and so does the editor when the mode says it
    /// is not for it.
    pub(in crate::ui::panel) fn run_mode_shortcut(
        &mut self,
        shortcut: &crate::extend::ModeShortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_editor_keys(window, cx) || !(shortcut.run)(&mut self.shared_state.write()) {
            cx.propagate();
            return;
        }
        self.after_mode_took(true, cx);
    }

    /// A consumed key or command may have changed the selection and what the
    /// tool views show.
    fn after_mode_took(&mut self, consumed: bool, cx: &mut Context<Self>) -> bool {
        let camera = self.tool_camera(cx);
        crate::tool_modes::ToolModeDispatcher::apply_requested_mode(
            &mut self.shared_state.write(),
            &self.gpu_engine,
            camera,
        );
        if consumed {
            self.sync_gizmo_to_helio();
            self.notify_tool_views(cx);
            cx.notify();
        }
        consumed
    }

    /// Tell the active tool mode a key it may be holding was released.
    pub(in crate::ui::panel) fn mode_key_released(
        &mut self,
        key: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) {
        let camera = self.tool_camera(cx);
        crate::tool_modes::ToolModeDispatcher::dispatch_key_up(
            &mut self.shared_state.write(),
            &self.gpu_engine,
            key,
            camera,
        );
        cx.notify();
    }

    /// In Level Edit, a key a plugin registered for the selected object
    /// enters its mode and is offered to it.
    pub(in crate::ui::panel) fn key_enters_mode(
        &mut self,
        key: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        use engine_backend::scene::SceneWorldExt as _;
        if key.modifiers.modified() {
            return false;
        }
        let mode = {
            let state = self.shared_state.read();
            if state.editor.tool_mode_registry.selected_id()
                != crate::tool_modes::ToolModeId::LEVEL_EDIT
            {
                return false;
            }
            let world = state.scene.world();
            world.selected_entity().and_then(|selected| {
                crate::extend::selection_mode_for_key(&world, selected, key.key.as_str())
                    .map(|entry| crate::tool_modes::ToolModeId(entry.mode))
            })
        };
        let Some(mode) = mode else {
            return false;
        };
        self.shared_state.write().editor.requested_tool_mode = Some(mode);
        self.after_mode_took(true, cx);
        self.mode_takes_key(key, cx);
        true
    }

    pub(in crate::ui::panel) fn on_run_tool_menu_item(
        &mut self,
        action: &toolbar::RunToolMenuItem,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let camera = self.tool_camera(cx);
        crate::tool_modes::ToolModeDispatcher::dispatch_menu(
            &mut self.shared_state.write(),
            &self.gpu_engine,
            action.0,
            camera,
        );
        self.after_mode_took(true, cx);
    }

    // Action handlers
    pub(in crate::ui::panel) fn on_select_tool(
        &mut self,
        _: &SelectTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.shared_state
            .write()
            .editor
            .set_tool(TransformTool::Select);
        self.queue_gizmo_mode_for_tool(TransformTool::Select);
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_move_tool(
        &mut self,
        _: &MoveTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.shared_state
            .write()
            .editor
            .set_tool(TransformTool::Move);
        self.queue_gizmo_mode_for_tool(TransformTool::Move);
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_rotate_tool(
        &mut self,
        _: &RotateTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.shared_state
            .write()
            .editor
            .set_tool(TransformTool::Rotate);
        self.queue_gizmo_mode_for_tool(TransformTool::Rotate);
        self.notify_tool_views(cx);
    }

    pub(in crate::ui::panel) fn on_scale_tool(
        &mut self,
        _: &ScaleTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.shared_state
            .write()
            .editor
            .set_tool(TransformTool::Scale);
        self.queue_gizmo_mode_for_tool(TransformTool::Scale);
        self.notify_tool_views(cx);
    }

    // Toolbar action handlers
    pub(in crate::ui::panel) fn on_set_tool_mode(
        &mut self,
        action: &toolbar::SetToolMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let camera = self.tool_camera(cx);
        let mut state = self.shared_state.write();
        crate::tool_modes::ToolModeDispatcher::select_tool_mode(
            &mut state,
            &self.gpu_engine,
            action.0,
            camera,
            crate::tool_modes::ViewportFrame::default(),
        );
        drop(state);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_set_viewport_debug_mode(
        &mut self,
        action: &toolbar::SetViewportDebugMode,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state.write().editor.viewport_debug_mode = action.0;
        cx.notify();
    }
}
