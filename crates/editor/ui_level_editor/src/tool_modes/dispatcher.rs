//! Dispatch pointer events and toolbar edits to the active editor mode.

use std::sync::Mutex;

use engine_backend::services::gpu_renderer::GpuRenderer;

use super::{
    level_edit::LevelEditMode, CameraFrame, EditorCommand, PointerKind, ToolMode, ToolModeContext,
    ToolModeId, ToolPointerEvent, ToolPointerResult, ViewportFrame,
};
use crate::state::LevelEditorState;

/// Edit operation produced by a declarative toolbar widget.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolWidgetEdit {
    SetSegmented {
        id: &'static str,
        value: &'static str,
    },
    SetSlider {
        id: &'static str,
        value: f32,
    },
    SetToggle {
        id: &'static str,
        on: bool,
    },
    Invoke {
        id: &'static str,
    },
}

pub struct ToolModeDispatcher;

impl ToolModeDispatcher {
    pub fn dispatch_pointer(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        event: &ToolPointerEvent,
        camera: CameraFrame,
        viewport: ViewportFrame,
    ) -> ToolPointerResult {
        let edits = matches!(event.kind, PointerKind::Down | PointerKind::Drag);
        for id in Self::active(state) {
            if edits && Self::is_refused(state, id) {
                break;
            }
            let result = Self::with_mode(state, gpu_engine, id, camera, viewport, |mode, ctx| {
                mode.on_pointer(event, ctx)
            });
            if result != ToolPointerResult::PassThrough {
                return result;
            }
        }
        ToolPointerResult::PassThrough
    }

    /// Offer a key to the active mode; whether it consumed it.
    pub fn dispatch_key(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        key: &gpui::Keystroke,
        camera: CameraFrame,
    ) -> bool {
        if Self::is_refused(state, state.editor.tool_mode_registry.selected_id()) {
            return false;
        }
        Self::with_selected(
            state,
            gpu_engine,
            camera,
            ViewportFrame::default(),
            |mode, ctx| mode.on_key(key, ctx),
        )
    }

    /// Tell the active mode a key was released.
    pub fn dispatch_key_up(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        key: &gpui::Keystroke,
        camera: CameraFrame,
    ) {
        Self::with_selected(
            state,
            gpu_engine,
            camera,
            ViewportFrame::default(),
            |mode, ctx| mode.on_key_up(key, ctx),
        )
    }

    /// Run a context menu entry of the active mode.
    pub fn dispatch_menu(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        id: &str,
        camera: CameraFrame,
    ) {
        if Self::is_refused(state, state.editor.tool_mode_registry.selected_id()) {
            return;
        }
        Self::with_selected(
            state,
            gpu_engine,
            camera,
            ViewportFrame::default(),
            |mode, ctx| mode.on_menu(id, ctx),
        )
    }

    /// Switch to the mode the last mode asked for
    /// ([`crate::state::editor`]'s `requested_tool_mode`), if any.
    pub fn apply_requested_mode(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        camera: CameraFrame,
    ) -> bool {
        let Some(id) = state.editor.requested_tool_mode.take() else {
            return false;
        };
        Self::select_tool_mode(state, gpu_engine, id, camera, ViewportFrame::default());
        true
    }

    /// Offer an editor command to the active mode; whether it consumed it.
    pub fn dispatch_command(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        command: EditorCommand,
        camera: CameraFrame,
    ) -> bool {
        for id in Self::active(state) {
            if command != EditorCommand::Cancel && Self::is_refused(state, id) {
                break;
            }
            let viewport = ViewportFrame::default();
            if Self::with_mode(state, gpu_engine, id, camera, viewport, |mode, ctx| {
                mode.on_command(command, ctx)
            }) {
                return true;
            }
        }
        false
    }

    /// The modes that act now ([`ToolModeRegistry::active_ids`]).
    fn active(state: &mut LevelEditorState) -> Vec<ToolModeId> {
        state.editor.tool_mode_registry.leave_disabled_mode();
        state.editor.tool_mode_registry.active_ids(state)
    }

    /// Whether the mode `id` may do nothing now: a tool writes to the world
    /// itself, and the copy is not synced. The person is told. Selecting goes on.
    fn is_refused(state: &mut LevelEditorState, id: ToolModeId) -> bool {
        let is_tool = id != LevelEditMode.id();
        is_tool && state.scene.is_out_of_sync() && state.scene.refuses_edits()
    }

    /// Run `run` on the active mode, which is taken out of the registry while
    /// it holds the state.
    fn with_selected<R>(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        camera: CameraFrame,
        viewport: ViewportFrame,
        run: impl FnOnce(&mut dyn ToolMode, &mut ToolModeContext) -> R,
    ) -> R {
        state.editor.tool_mode_registry.leave_disabled_mode();
        let id = state.editor.tool_mode_registry.selected_id();
        Self::with_mode(state, gpu_engine, id, camera, viewport, run)
    }

    /// Run `run` on the mode `id`, taken out of the registry likewise.
    fn with_mode<R>(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        id: ToolModeId,
        camera: CameraFrame,
        viewport: ViewportFrame,
        run: impl FnOnce(&mut dyn ToolMode, &mut ToolModeContext) -> R,
    ) -> R {
        let (mut active_mode, idx) = state
            .editor
            .tool_mode_registry
            .swap_out(id, Box::new(LevelEditMode));
        let result = {
            let mut ctx = ToolModeContext {
                state,
                gpu_engine,
                camera,
                viewport,
            };
            run(active_mode.as_mut(), &mut ctx)
        };
        state
            .editor
            .tool_mode_registry
            .restore_swapped(idx, active_mode);
        result
    }

    /// Hand a use of one of the mode's toolbar controls to it.
    pub fn dispatch_widget_edit(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        edit: &ToolWidgetEdit,
    ) {
        for id in Self::active(state) {
            let (camera, viewport) = (CameraFrame::default(), ViewportFrame::default());
            Self::with_mode(state, gpu_engine, id, camera, viewport, |mode, ctx| {
                mode.on_widget(edit, ctx)
            });
        }
        // A control may ask for another mode.
        Self::apply_requested_mode(state, gpu_engine, CameraFrame::default());
    }

    pub fn select_tool_mode(
        state: &mut LevelEditorState,
        gpu_engine: &Mutex<GpuRenderer>,
        id: ToolModeId,
        camera: CameraFrame,
        viewport: ViewportFrame,
    ) {
        if state.editor.tool_mode_registry.selected_id() == id {
            return;
        }

        let (mut old_mode, old_idx) = state
            .editor
            .tool_mode_registry
            .swap_selected(Box::new(LevelEditMode));
        {
            let mut ctx = ToolModeContext {
                state,
                gpu_engine,
                camera,
                viewport,
            };
            old_mode.on_mode_exited(&mut ctx);
        }
        state
            .editor
            .tool_mode_registry
            .restore_swapped(old_idx, old_mode);

        state.editor.tool_mode_registry.select(id, None);

        let (mut new_mode, new_idx) = state
            .editor
            .tool_mode_registry
            .swap_selected(Box::new(LevelEditMode));
        {
            let mut ctx = ToolModeContext {
                state,
                gpu_engine,
                camera,
                viewport,
            };
            new_mode.on_mode_entered(&mut ctx);
        }
        state
            .editor
            .tool_mode_registry
            .restore_swapped(new_idx, new_mode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::services::gpu_renderer::GpuRendererBuilder;

    /// Consumes Delete and the X key, nothing else.
    #[derive(Clone)]
    struct FaceMode;

    impl ToolMode for FaceMode {
        fn id(&self) -> ToolModeId {
            ToolModeId("test.faces")
        }
        fn label(&self) -> String {
            "Faces".into()
        }
        fn icon(&self) -> ui::IconName {
            ui::IconName::BoxIso
        }
        fn description(&self) -> String {
            String::new()
        }
        fn on_mode_entered(&mut self, _ctx: &mut ToolModeContext) {}
        fn on_mode_exited(&mut self, _ctx: &mut ToolModeContext) {}
        fn on_pointer(
            &mut self,
            _event: &ToolPointerEvent,
            _ctx: &mut ToolModeContext,
        ) -> ToolPointerResult {
            ToolPointerResult::PassThrough
        }
        fn on_key(&mut self, key: &gpui::Keystroke, _ctx: &mut ToolModeContext) -> bool {
            key.key == "x"
        }
        fn on_command(&mut self, command: EditorCommand, _ctx: &mut ToolModeContext) -> bool {
            command == EditorCommand::Delete
        }
        fn clone_box(&self) -> Box<dyn ToolMode> {
            Box::new(self.clone())
        }
    }

    #[test]
    fn keys_and_commands_go_to_the_active_mode_first() {
        // Never drawn with: no GPU.
        let gpu = Mutex::new(GpuRendererBuilder::new(1, 1).build());
        let mut state = LevelEditorState::new();
        let camera = CameraFrame::default();
        let key = |name: &str| gpui::Keystroke {
            key: name.into(),
            ..Default::default()
        };
        let command = |state: &mut LevelEditorState, command| {
            ToolModeDispatcher::dispatch_command(state, &gpu, command, camera)
        };

        // Level Edit consumes nothing.
        assert!(!command(&mut state, EditorCommand::Delete));
        assert!(!ToolModeDispatcher::dispatch_key(
            &mut state,
            &gpu,
            &key("x"),
            camera
        ));

        state.editor.tool_mode_registry.register(Box::new(FaceMode));
        state
            .editor
            .tool_mode_registry
            .select(ToolModeId("test.faces"), None);
        assert!(command(&mut state, EditorCommand::Delete));
        assert!(!command(&mut state, EditorCommand::Duplicate));
        assert!(!command(&mut state, EditorCommand::Cancel));
        assert!(ToolModeDispatcher::dispatch_key(
            &mut state,
            &gpu,
            &key("x"),
            camera
        ));
        assert!(!ToolModeDispatcher::dispatch_key(
            &mut state,
            &gpu,
            &key("w"),
            camera
        ));
        // The mode is back in the registry afterwards.
        assert_eq!(state.editor.tool_mode_registry.selected().label(), "Faces");

        // A tool writes to the world itself, so it waits for the session.
        let sync: &'static engine_fs::sync_status::SyncStatusStore = Box::leak(Box::default());
        sync.begin(std::path::Path::new("/project"));
        state.scene.sync = sync;
        assert!(!command(&mut state, EditorCommand::Delete));
        sync.set_ready(true);
        assert!(command(&mut state, EditorCommand::Delete));
    }

    /// Counts what reaches it.
    #[derive(Clone)]
    struct CountingMode(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl CountingMode {
        fn count(&self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl ToolMode for CountingMode {
        fn id(&self) -> ToolModeId {
            ToolModeId("test.counting")
        }
        fn label(&self) -> String {
            "Counting".into()
        }
        fn icon(&self) -> ui::IconName {
            ui::IconName::BoxIso
        }
        fn description(&self) -> String {
            String::new()
        }
        fn on_mode_entered(&mut self, _ctx: &mut ToolModeContext) {}
        fn on_mode_exited(&mut self, _ctx: &mut ToolModeContext) {}
        fn on_pointer(
            &mut self,
            _event: &ToolPointerEvent,
            _ctx: &mut ToolModeContext,
        ) -> ToolPointerResult {
            self.count();
            ToolPointerResult::Consumed
        }
        fn on_key(&mut self, _key: &gpui::Keystroke, _ctx: &mut ToolModeContext) -> bool {
            self.count();
            true
        }
        fn on_key_up(&mut self, _key: &gpui::Keystroke, _ctx: &mut ToolModeContext) {
            self.count();
        }
        fn on_command(&mut self, _command: EditorCommand, _ctx: &mut ToolModeContext) -> bool {
            self.count();
            true
        }
        fn clone_box(&self) -> Box<dyn ToolMode> {
            Box::new(self.clone())
        }
    }

    /// Send one of each kind of input; how much of it the counting mode got.
    fn send_input(
        state: &mut LevelEditorState,
        gpu: &Mutex<GpuRenderer>,
        counted: &std::sync::atomic::AtomicUsize,
    ) -> usize {
        let before = counted.load(std::sync::atomic::Ordering::SeqCst);
        let camera = CameraFrame::default();
        let key = gpui::Keystroke {
            key: "x".into(),
            ..Default::default()
        };
        let click = ToolPointerEvent {
            kind: PointerKind::Down,
            button: Some(gpui::MouseButton::Left),
            norm_x: 0.5,
            norm_y: 0.5,
            holding_mods: Default::default(),
        };
        ToolModeDispatcher::dispatch_pointer(state, gpu, &click, camera, ViewportFrame::default());
        ToolModeDispatcher::dispatch_key(state, gpu, &key, camera);
        ToolModeDispatcher::dispatch_key_up(state, gpu, &key, camera);
        ToolModeDispatcher::dispatch_command(state, gpu, EditorCommand::Delete, camera);
        counted.load(std::sync::atomic::Ordering::SeqCst) - before
    }

    #[derive(Clone)]
    struct SelectionTool;

    impl ToolMode for SelectionTool {
        fn id(&self) -> ToolModeId {
            ToolModeId("test.selection")
        }
        fn label(&self) -> String {
            "Selection".into()
        }
        fn icon(&self) -> ui::IconName {
            ui::IconName::FrameSelect
        }
        fn description(&self) -> String {
            String::new()
        }
        fn listed(&self) -> bool {
            false
        }
        fn applies_to_selection(&self, _state: &LevelEditorState) -> bool {
            true
        }
        fn on_mode_entered(&mut self, _ctx: &mut ToolModeContext) {}
        fn on_mode_exited(&mut self, _ctx: &mut ToolModeContext) {}
        fn on_pointer(
            &mut self,
            _event: &ToolPointerEvent,
            _ctx: &mut ToolModeContext,
        ) -> ToolPointerResult {
            ToolPointerResult::Consumed
        }
        fn clone_box(&self) -> Box<dyn ToolMode> {
            Box::new(self.clone())
        }
    }

    #[test]
    fn a_tool_for_the_selection_runs_in_level_edit_only_while_its_plugin_is_on() {
        let gpu = Mutex::new(GpuRendererBuilder::new(1, 1).build());
        let mut state = LevelEditorState::new();
        let registry = &mut state.editor.tool_mode_registry;
        registry.register_from("test_plugin", Box::new(SelectionTool));
        registry.set_enabled_check(|_| true);
        let click = |state: &mut LevelEditorState| {
            let event = ToolPointerEvent {
                kind: PointerKind::Down,
                button: Some(gpui::MouseButton::Left),
                norm_x: 0.5,
                norm_y: 0.5,
                holding_mods: Default::default(),
            };
            ToolModeDispatcher::dispatch_pointer(
                state,
                &gpu,
                &event,
                CameraFrame::default(),
                ViewportFrame::default(),
            )
        };

        assert_eq!(click(&mut state), ToolPointerResult::Consumed);
        assert_eq!(
            state.editor.tool_mode_registry.selected_id(),
            ToolModeId::LEVEL_EDIT
        );

        state.editor.tool_mode_registry.set_enabled_check(|_| false);
        assert_eq!(click(&mut state), ToolPointerResult::PassThrough);
    }

    /// A mode that is not selected, or whose plugin has been disabled, gets
    /// neither pointer nor key input.
    #[test]
    fn a_hidden_or_disabled_mode_gets_no_input() {
        let gpu = Mutex::new(GpuRendererBuilder::new(1, 1).build());
        let mut state = LevelEditorState::new();
        let counted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let registry = &mut state.editor.tool_mode_registry;
        registry.register_from("test_plugin", Box::new(CountingMode(counted.clone())));
        registry.set_enabled_check(|_| true);

        // Registered but not selected.
        assert_eq!(send_input(&mut state, &gpu, &counted), 0);

        let id = ToolModeId("test.counting");
        state.editor.tool_mode_registry.select(id, None);
        assert_eq!(send_input(&mut state, &gpu, &counted), 4);

        // Its plugin is disabled while it is selected.
        state
            .editor
            .tool_mode_registry
            .set_enabled_check(|origin| origin != "test_plugin");
        assert_eq!(send_input(&mut state, &gpu, &counted), 0);
        assert_eq!(
            state.editor.tool_mode_registry.selected_id(),
            ToolModeId::LEVEL_EDIT
        );
    }
}
