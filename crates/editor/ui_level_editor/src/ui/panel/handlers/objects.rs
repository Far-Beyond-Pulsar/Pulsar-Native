use super::*;
use crate::LevelEditorState;

/// Undo, or with `redo` redo, the level's last edit now, reading closed regions it
/// needs on this thread. Whether anything changed. The keys and the viewport's
/// controller do it through `ui::regions::step_history`.
pub(crate) fn step_history(state: &mut LevelEditorState, redo: bool) -> bool {
    let stepped = if redo {
        state.scene.redo()
    } else {
        // A plugin's interaction still open is the newest edit.
        crate::extend::finish_interactions(state, true);
        state.scene.undo()
    };
    if stepped {
        state.scene.bump_revision(true);
    }
    stepped
}

impl LevelEditorPanel {
    pub(in crate::ui::panel) fn on_add_object(
        &mut self,
        _: &AddObject,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::commands::{execute_command, SceneCommand};
        let mut state = self.shared_state.write();
        execute_command(
            &mut state,
            SceneCommand::AddObject {
                data: SceneObjectData {
                    id: String::new(),
                    name: "New Object".to_string(),
                    object_type: ObjectType::Empty,
                    transform: Transform::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    scene_path: String::new(),
                    props: Default::default(),
                    component_instances: None,
                },
                parent_id: None,
            },
        );
        drop(state);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_add_object_of_type(
        &mut self,
        action: &AddObjectOfType,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Asked before the state is locked: it reads the scene.
        let view_point = match action.world_position {
            Some(_) => None,
            None => self
                .gpu_engine
                .lock()
                .ok()
                .and_then(|gpu| gpu.editor_view_point()),
        };
        let mut state = self.shared_state.write();
        if let Some(position) = action.world_position {
            crate::scene_edit::create::create_at(&mut state, &action.object_type, position);
        } else {
            crate::scene_edit::create::create(&mut state, &action.object_type, view_point);
        }
        drop(state);
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_delete_object(
        &mut self,
        _: &DeleteObject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        if self.mode_takes_command(crate::tool_modes::EditorCommand::Delete, cx) {
            return;
        }
        let removed = crate::ui::hierarchy::delete_selection(&mut self.shared_state.write());
        if removed > 0 {
            self.sync_gizmo_to_helio();
        }
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_duplicate_object(
        &mut self,
        _: &DuplicateObject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcut_taken(window, cx) {
            return;
        }
        if self.mode_takes_command(crate::tool_modes::EditorCommand::Duplicate, cx) {
            return;
        }
        let copies = crate::ui::hierarchy::duplicate_selection(&mut self.shared_state.write());
        if !copies.is_empty() {
            self.sync_gizmo_to_helio();
        }
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_copy(
        &mut self,
        _: &crate::ui::actions::Copy,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::hierarchy::copy_selection(&mut self.shared_state.write());
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_cut(
        &mut self,
        _: &crate::ui::actions::Cut,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Cut ends in a delete, which a tool mode may mean for something of
        // its own (a spline's point).
        if self.mode_takes_command(crate::tool_modes::EditorCommand::Delete, cx) {
            return;
        }
        if crate::ui::hierarchy::cut_selection(&mut self.shared_state.write()) > 0 {
            self.sync_gizmo_to_helio();
        }
        cx.notify();
    }

    pub(in crate::ui::panel) fn on_paste(
        &mut self,
        _: &crate::ui::actions::Paste,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::ui::hierarchy::paste_clipboard(&mut self.shared_state.write()).is_empty() {
            self.sync_gizmo_to_helio();
        }
        cx.notify();
    }

    /// Undo the last mutating scene command. The restore
    /// writes through the World like any edit, so the renderer follows it
    /// from the revision; only the gizmo needs re-syncing.
    pub(in crate::ui::panel) fn on_undo(
        &mut self,
        _: &crate::ui::actions::Undo,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor();
        let stepped = crate::ui::regions::step_history(&self.shared_state, false, executor);
        if stepped {
            self.sync_gizmo_to_helio();
        }
        cx.notify();
    }

    /// Redo the last undone scene command. See [`Self::on_undo`]'s doc.
    pub(in crate::ui::panel) fn on_redo(
        &mut self,
        _: &crate::ui::actions::Redo,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor();
        let stepped = crate::ui::regions::step_history(&self.shared_state, true, executor);
        if stepped {
            self.sync_gizmo_to_helio();
        }
        cx.notify();
    }

    /// The Edit menu's Undo, for a plugin's panel (the spline panel's
    /// buttons).
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_undo(&crate::ui::actions::Undo, window, cx);
    }

    /// The Edit menu's Redo, for a plugin's panel.
    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_redo(&crate::ui::actions::Redo, window, cx);
    }

    pub(in crate::ui::panel) fn on_select_object(
        &mut self,
        action: &SelectObject,
        _: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .scene
            .select_object(Some(action.object_id.clone()));
        self.sync_gizmo_to_helio(); // Sync gizmo to follow selected object
                                    // Selection is observed by the hierarchy and properties panels' own
                                    // frame pumps. Notifying this root view rebuilds the entire dock tree
                                    // for a change those panels can handle locally.
    }

    pub(in crate::ui::panel) fn on_toggle_object_expanded(
        &mut self,
        action: &ToggleObjectExpanded,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shared_state
            .write()
            .hierarchy
            .toggle_object_expanded(&action.object_id);
        cx.notify();
    }
}
