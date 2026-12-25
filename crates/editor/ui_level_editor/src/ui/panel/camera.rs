use super::*;

/// The viewport's camera, for what starts from the view: Play, saving, placing an object. From the mailbox, which
/// always answers: the renderer itself is locked for the whole of a frame, and a missed read would start Play at the
/// origin and save the level without its camera.
pub(crate) fn editor_camera(mailbox: &HelioEditorMailbox) -> LevelEditorCameraState {
    let camera = mailbox.camera();
    LevelEditorCameraState {
        position: camera.position,
        yaw: camera.yaw,
        pitch: camera.pitch,
    }
}

impl LevelEditorPanel {
    /// Cheap read-only snapshot of the Play-In-Editor state this panel acts on.
    pub(super) fn pie_signature(&self) -> (bool, bool, bool, bool) {
        let st = self.shared_state.read();
        (
            st.play.pie.building,
            st.play.pie.active,
            st.play.pie.pending_start.is_some(),
            st.play.pie.last_error.is_some(),
        )
    }

    pub fn toggle_rendering(&mut self) {
        let current = self
            .render_enabled
            .load(std::sync::atomic::Ordering::Relaxed);
        self.render_enabled
            .store(!current, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn tool_to_gizmo(
        tool: TransformTool,
    ) -> (engine_backend::scene::GizmoType, engine_backend::GizmoMode) {
        use engine_backend::scene::GizmoType as SceneGizmoType;
        use engine_backend::GizmoMode;
        match tool {
            TransformTool::Select => (SceneGizmoType::None, GizmoMode::Translate),
            TransformTool::Move => (SceneGizmoType::Translate, GizmoMode::Translate),
            TransformTool::Rotate => (SceneGizmoType::Rotate, GizmoMode::Rotate),
            TransformTool::Scale => (SceneGizmoType::Scale, GizmoMode::Scale),
        }
    }

    pub(super) fn sync_gizmo_to_helio(&mut self) {
        let tool = self.shared_state.read().editor.current_tool;
        let (_, helio_mode) = Self::tool_to_gizmo(tool);
        // Mailbox, not `gpu_engine.lock()` -- fires on every tool hotkey
        // press, frequent enough that a dropped tick (the old blocking-lock
        // site's failure mode when contended) would be visibly janky. See
        // `HelioEditorMailbox`'s doc.
        if let Some(mailbox) = &self.helio_mailbox {
            mailbox.queue_gizmo(helio_mode);
        }
    }

    pub(super) fn queue_gizmo_mode_for_tool(&mut self, tool: TransformTool) {
        let (_, helio_mode) = Self::tool_to_gizmo(tool);
        if let Some(mailbox) = &self.helio_mailbox {
            mailbox.queue_gizmo(helio_mode);
        }
    }

    pub(super) fn current_editor_camera_state(&self) -> Option<LevelEditorCameraState> {
        self.helio_mailbox.as_ref().map(editor_camera)
    }

    /// A loaded level's saved camera, unless the camera moved since `mark`
    /// (`HelioEditorMailbox::camera_mark` at the start of the load).
    pub(super) fn apply_saved_camera_state(
        &mut self,
        camera: Option<&LevelEditorCameraState>,
        mark: u64,
    ) {
        if let (Some(camera), Some(mailbox)) = (camera, &self.helio_mailbox) {
            mailbox.queue_saved_camera(
                EditorCameraState {
                    position: camera.position,
                    yaw: camera.yaw,
                    pitch: camera.pitch,
                },
                mark,
            );
        }
    }

    pub(super) fn apply_editor_camera_state(&mut self, camera: Option<&LevelEditorCameraState>) {
        let Some(camera) = camera else {
            return;
        };
        if let Some(mailbox) = &self.helio_mailbox {
            mailbox.queue_camera(EditorCameraState {
                position: camera.position,
                yaw: camera.yaw,
                pitch: camera.pitch,
            });
        }
    }
}
