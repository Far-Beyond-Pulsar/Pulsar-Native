//! The level editor's keys. They are actions with default bindings
//! ([`crate::extend::bind_level_editor_shortcuts`]), so the Keyboard Shortcuts
//! window can change them.

use super::*;
use crate::state::camera_bookmarks;
// Named: gpui has a `SelectAll` of its own.
use crate::ui::actions::SelectAll;

impl LevelEditorPanel {
    /// Notes each key press for [`Self::shortcut_taken`]: a binding runs its
    /// action before any key listener sees the key.
    pub(super) fn watch_keys(cx: &mut Context<Self>) -> gpui::Subscription {
        let panel = cx.weak_entity();
        cx.intercept_keystrokes(move |event, _, cx| {
            let press = gpui::KeyDownEvent {
                keystroke: event.keystroke.clone(),
                is_held: event.is_held,
                prefer_character_input: false,
            };
            let _ = panel.update(cx, |this, _| this.pressed_key = Some(press));
            let panel = panel.clone();
            // Forgotten once the key is dispatched.
            cx.defer(move |cx| {
                let _ = panel.update(cx, |this, _| this.pressed_key = None);
            });
        })
    }

    /// Whether the action running now is not the editor's to do: a key press
    /// that the camera, a held mouse button or a text field owns, a repeat,
    /// or a key the active tool mode takes. False for a menu or a button.
    pub(super) fn shortcut_taken(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = self.pressed_key.take() else {
            return false;
        };
        if !self.has_editor_keys(window, cx) {
            cx.propagate();
            return true;
        }
        // Releasing the right button with a movement key still down repeats
        // that key; it must not switch tools.
        if press.is_held || window.pressed_mouse_button().is_some() {
            return true;
        }
        let key = &press.keystroke;
        if key.key == "escape" && !key.modifiers.modified() {
            self.mode_takes_command(crate::tool_modes::EditorCommand::Cancel, cx)
        } else {
            self.mode_takes_key(key, cx)
        }
    }

    pub(super) fn on_cycle_tool(
        &mut self,
        _: &CycleTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        let current = self.shared_state.read().editor.current_tool;
        match current {
            TransformTool::Select | TransformTool::Scale => {
                self.on_move_tool(&MoveTool, window, cx)
            }
            TransformTool::Move => self.on_rotate_tool(&RotateTool, window, cx),
            TransformTool::Rotate => self.on_scale_tool(&ScaleTool, window, cx),
        }
    }

    pub(super) fn on_toggle_gizmo_space(
        &mut self,
        _: &ToggleGizmoSpace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        {
            let mut state = self.shared_state.write();
            let space = crate::state::next_gizmo_space(state.editor.gizmo_space);
            state.editor.set_gizmo_space(space);
        }
        self.notify_tool_views(cx);
    }

    pub(super) fn on_deselect(
        &mut self,
        _: &Deselect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.shared_state.write().scene.select_object(None);
        if let Some(mailbox) = &self.helio_mailbox {
            mailbox.queue_deselect();
        }
        cx.notify();
    }

    pub(super) fn on_select_all(
        &mut self,
        _: &SelectAll,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.select_by(crate::ui::selection::SelectOp::All, cx);
    }

    pub(super) fn on_select_similar(
        &mut self,
        _: &SelectSimilar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.select_by(
            crate::ui::selection::SelectOp::Similar(crate::ui::selection::Similarity::Settings),
            cx,
        );
    }

    fn select_by(&mut self, op: crate::ui::selection::SelectOp, cx: &mut Context<Self>) {
        crate::ui::selection::select(&mut self.shared_state.write(), op);
        self.sync_gizmo_to_helio();
        cx.notify();
    }

    pub(super) fn on_move_object_up(
        &mut self,
        _: &MoveObjectUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.move_in_hierarchy(true, cx);
    }

    pub(super) fn on_move_object_down(
        &mut self,
        _: &MoveObjectDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        self.move_in_hierarchy(false, cx);
    }

    fn move_in_hierarchy(&mut self, up: bool, cx: &mut Context<Self>) {
        let Some(id) = self.shared_state.read().scene.selected_object() else {
            return;
        };
        let mut state = self.shared_state.write();
        let neighbor =
            crate::core::commands::object::sibling_neighbor(&state.scene.world(), &id, up);
        if let Some(other) = neighbor {
            crate::core::commands::execute_command(
                &mut state,
                crate::core::commands::SceneCommand::SwapSiblings { id, other },
            );
        }
        cx.notify();
    }

    pub(super) fn on_drop_to_floor(
        &mut self,
        _: &DropToFloor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        {
            let mut state = self.shared_state.write();
            let moved = engine_backend::scene::pick::drop_to_floor(&mut state.scene.world_mut());
            state.scene.record_gizmo_drag(&moved);
        }
        self.sync_gizmo_to_helio();
        cx.notify();
    }

    pub(super) fn on_toggle_surface_snap(
        &mut self,
        _: &ToggleSurfaceSnap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        {
            let mut state = self.shared_state.write();
            let on = !state.editor.surface_snap;
            state.editor.set_surface_snap(on);
        }
        self.notify_tool_views(cx);
    }

    fn set_camera_bookmark(&mut self, slot: u8, window: &mut Window, cx: &mut Context<Self>) {
        use ui::notification::Notification;
        if self.shortcut_taken(window, cx) {
            return;
        }
        let Some(camera) = self.current_editor_camera_state() else {
            return;
        };
        let level = self.shared_state.read().scene.current_scene.clone();
        let saved = match (engine_state::get_project_path(), level) {
            (Some(project), Some(level)) => {
                camera_bookmarks::set(project.as_ref(), &level, slot, camera)
            }
            _ => Err(anyhow::anyhow!("Save the level first")),
        };
        let notification = match saved {
            Ok(()) => Notification::success(format!("Camera bookmark {slot} set")),
            Err(error) => Notification::error("Camera bookmark not set").message(error.to_string()),
        };
        window.push_notification(notification, cx);
    }

    fn jump_to_camera_bookmark(&mut self, slot: u8, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .pressed_key
            .as_ref()
            .map(|press| press.keystroke.clone());
        // The number also enters a shape's edit mode, which comes first.
        if self.shortcut_taken(window, cx) || key.is_some_and(|key| self.key_enters_mode(&key, cx))
        {
            return;
        }
        let level = self.shared_state.read().scene.current_scene.clone();
        let (Some(project), Some(level)) = (engine_state::get_project_path(), level) else {
            return;
        };
        match camera_bookmarks::get(project.as_ref(), &level, slot) {
            Some(camera) => self.fly_editor_camera_to(&camera),
            None => window.push_notification(
                Notification::info(format!("No camera bookmark {slot} in this level")),
                cx,
            ),
        }
    }

    /// Adds the bookmark actions' listeners to `content`.
    pub(super) fn on_camera_bookmarks<E: InteractiveElement>(
        content: E,
        cx: &mut Context<Self>,
    ) -> E {
        macro_rules! listen {
            ($($slot:literal $set:ident $jump:ident),*) => {
                content$(
                    .on_action(cx.listener(|this, _: &$set, window, cx| {
                        this.set_camera_bookmark($slot, window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &$jump, window, cx| {
                        this.jump_to_camera_bookmark($slot, window, cx)
                    }))
                )*
            };
        }
        listen!(
            1 SetCameraBookmark1 JumpToCameraBookmark1,
            2 SetCameraBookmark2 JumpToCameraBookmark2,
            3 SetCameraBookmark3 JumpToCameraBookmark3,
            4 SetCameraBookmark4 JumpToCameraBookmark4,
            5 SetCameraBookmark5 JumpToCameraBookmark5,
            6 SetCameraBookmark6 JumpToCameraBookmark6,
            7 SetCameraBookmark7 JumpToCameraBookmark7,
            8 SetCameraBookmark8 JumpToCameraBookmark8,
            9 SetCameraBookmark9 JumpToCameraBookmark9
        )
    }
}
