//! LevelEditorPanel — the level editor's dock container.
//!
//! Owns construction, the dock workspace and its reconciliation with the active
//! tool mode / Play-In-Editor state, and the root element tree. The `on_*`
//! action handlers live in the sibling [`handlers`] module; the
//! Play-In-Editor dylib build pipeline lives in [`pie`].

mod camera;
pub(crate) use camera::editor_camera;
mod handlers;
// The undo and redo every part of the editor shares.
pub(crate) use handlers::step_history;
mod autosave;
pub(in crate::ui::panel) use autosave::discard_unsaved as discard_recovery;
mod lifecycle;
pub(crate) mod pie;
mod playback_host;
pub(crate) mod split_viewports;
mod startup_level;
mod workspace_sync;

use gpui::*;
use rust_i18n::t;
use ui::{
    dock::{DockItem, Panel, PanelEvent},
    resizable::ResizableState,
    v_flex,
    workspace::Workspace,
};
// HelioViewport — GPUI-native Helio 3D viewport
use super::viewport::helio_viewport::HelioViewport;

use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use std::sync::{Arc, Mutex};
use ui::confirm::ConfirmHost;
use ui::settings::EngineSettings;
use ui::{notification::Notification, ContextModal as _};

use super::actions::*;
use super::viewport::input_state::InputState;
use super::{ToolbarView, ViewportPanel};
use crate::ai_sessions;
use crate::scene_edit::LevelEditorCameraState;
use crate::{LevelEditorState, TransformTool};
use engine_backend::subsystems::render::{EditorCameraState, HelioEditorMailbox};

/// Main Level Editor Panel - Orchestrates all sub-components
///
/// Invalidation model: this panel owns almost nothing that other panels need.
/// Every sub-panel (toolbar, status bar, hierarchy, properties, viewport) is
/// its own cached view with its own frame pump watching exactly the state it
/// renders, so scene edits invalidate only the panels that display them.
/// This panel re-renders only for what IT displays: the Play-In-Editor Game
/// tab, and the tab title (scene path / unsaved marker). See
/// `frame_pump`'s doc for why polling beats cross-panel notify cascades here.
pub struct LevelEditorPanel {
    focus_handle: FocusHandle,
    /// Asks before another scene replaces unsaved changes.
    confirm: ConfirmHost,

    // UI components are separate entities rendered with `AnyView::cached`.
    toolbar: Entity<ToolbarView>,
    viewport_input_state: Arc<InputState>,

    // Helio viewport rendered via WgpuSurfaceHandle
    viewport: Entity<HelioViewport>,
    gpu_engine: Arc<Mutex<GpuRenderer>>, // Full GPU renderer from backend
    // Cheap, `gpu_engine`-lock-free handle for one-shot editor commands
    // (gizmo mode, deselect) -- see `HelioEditorMailbox`'s
    // doc. Fetched once at construction, not re-locked per command.
    helio_mailbox: Option<HelioEditorMailbox>,
    render_enabled: Arc<std::sync::atomic::AtomicBool>,

    /// Viewports added by the split buttons, each with a renderer of its own
    /// over this editor's scene. Shared with the poller, which feeds them the
    /// same tool and selection changes as the primary viewport.
    extra_viewports: split_viewports::ExtraViewports,

    // Shared state for all panels (single source of truth)
    shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
    /// This editor's entry in the live-scene directory.
    _published_scene: engine_backend::services::scene_directory::PublishedScene,

    // Workspace for draggable panels
    workspace: Option<Entity<Workspace>>,

    /// The viewport tab, whose options bar shows the transform tool.
    viewport_panel: Option<WeakEntity<crate::ViewportPanelWrapper>>,

    // Play In Editor: the Game tab is opened when the game starts
    // and removed on stop. `game_panel` is the live tab entity, if open.
    game_panel: Option<Entity<crate::ui::viewport::game_viewport::GameViewport>>,

    /// Subscribes this editor to playback commands while held (dropping it
    /// releases the host); see `playback_host`.
    _playback_host: playback_host::PlaybackHostBinding,

    /// Last `(building, active, pending_start, has_error)` tuple that
    /// [`Self::sync_game_tab`] acted on. Render runs several times per second
    /// (viewport publishes dirty every ancestor); without this guard each of
    /// those renders would take a write lock on the shared state for nothing.
    applied_pie_signature: Option<(bool, bool, bool, bool)>,

    /// Last tool-mode id [`Self::sync_mode_layout`] reconciled the dock area
    /// against, guarding it the same way `applied_pie_signature` guards
    /// `sync_game_tab` — this runs on every render, so a plain `!=` check on
    /// a `Copy` id is what keeps it from touching the dock area for nothing.
    /// Mode panel entities are cached by id so their local navigation,
    /// search, collapse and scroll state survives mode switches.
    /// The tool mode and level kind the left dock was last laid out for.
    applied_mode_layout: Option<(crate::tool_modes::ToolModeId, Option<&'static str>)>,
    mode_panels:
        std::collections::HashMap<crate::tool_modes::ToolModeId, Vec<Arc<dyn ui::dock::PanelView>>>,
    /// A level kind's panels, by the kind's id (cached like the modes').
    level_panels: std::collections::HashMap<&'static str, Vec<Arc<dyn ui::dock::PanelView>>>,

    // Keeps the polling task alive for the lifetime of the panel.
    _root_input_poller: gpui::Task<()>,

    /// A gizmo drag on a Static/Stationary object, handed over by the
    /// poller and shown as a notification on the next render.
    pending_static_drag_warning: Option<engine_backend::subsystems::render::StaticDragWarning>,
    /// A recovery copy of the level that was just loaded, to be asked about on
    /// the next render.
    pending_recovery: Option<crate::recovery::Offer>,
    /// Objects already warned about this session: one notice per object,
    /// not one per drag.
    warned_static_drags: std::collections::HashSet<String>,

    /// What the editor's tab shows of the shared state (its file, whether it
    /// has unsaved changes, the file type's icon), as last read. The sidebar and
    /// the dock draw a tab on every render and read it through the `Panel`
    /// methods; a writer of the state (a level load applying objects, a save)
    /// would hold the UI thread for as long as it writes, so a tab is drawn
    /// from this copy whenever the state is not free at that instant.
    decoration: parking_lot::Mutex<TabDecoration>,

    /// Rebuilds placed class instances when a class asset is updated.
    _class_updates: plugin_editor_api::AssetSubscription,
    /// Updated meshes, images and materials reload in place.
    _asset_reloads: plugin_editor_api::AssetSubscription,
}

/// The shared state's answers a tab is drawn from ([`LevelEditorPanel::decoration`]).
#[derive(Clone, Default)]
pub(crate) struct TabDecoration {
    file: Option<std::path::PathBuf>,
    unsaved: bool,
    icon: Option<ui::IconName>,
}

impl LevelEditorPanel {
    /// The tab decoration now: read from the state when it is free, else the
    /// last one read. Never waits for the state's writer: the UI thread
    /// draws tabs, and no lock it waits for may be held by a worker.
    fn tab_decoration(&self) -> TabDecoration {
        profiling::profile_scope!("LevelEditorPanel::tab_decoration");
        let Some(state) = self.shared_state.try_read() else {
            profiling::profile_scope!("LevelEditorPanel::tab_decoration (state busy: last copy)");
            return self.decoration.lock().clone();
        };
        let file = state.scene.tab_file().map(ToOwned::to_owned);
        let unsaved = state.scene.is_unsaved();
        drop(state);
        let mut cached = self.decoration.lock();
        if cached.file != file || cached.icon.is_none() {
            // The file type's icon from the plugin manager's registry
            // (`try_read`: tabs are drawn while a layout restore or file open
            // holds the manager's write lock on this same thread).
            cached.icon = file.as_ref().and_then(|path| {
                plugin_manager::global()?
                    .try_read()
                    .and_then(|manager| manager.get_file_type_for_path(path).cloned())
                    .map(|file_type| file_type.icon.clone())
            });
        }
        cached.file = file;
        cached.unsaved = unsaved;
        cached.clone()
    }
}

impl Drop for LevelEditorPanel {
    fn drop(&mut self) {
        ai_sessions::unregister_editor(&self.shared_state);
    }
}

impl Panel for LevelEditorPanel {
    fn panel_name(&self) -> &'static str {
        "Level Editor"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        let state = self.tab_decoration();
        div()
            .child(if let Some(ref scene) = state.file {
                format!(
                    "Level Editor - {}{}",
                    scene
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Untitled"),
                    if state.unsaved { " *" } else { "" }
                )
            } else {
                "Level Editor".to_string()
            })
            .into_any_element()
    }

    fn dump(&self, _cx: &App) -> ui::dock::PanelState {
        ui::dock::PanelState {
            panel_name: self.panel_name().to_string(),
            ..Default::default()
        }
    }

    fn panel_file_path(&self, _cx: &App) -> Option<std::path::PathBuf> {
        self.tab_decoration().file
    }

    fn tab_icon(&self, _cx: &App) -> Option<ui::IconName> {
        self.tab_decoration().icon
    }

    fn tab_unsaved(&self, _cx: &App) -> bool {
        self.tab_decoration().unsaved
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut App) {
        if active {
            crate::core::collab::carets::SessionCarets::install(&self.shared_state, cx);
        }
        self.viewport
            .update(cx, |v, _| v.set_tab_active(true, active));
        if let Some(game) = &self.game_panel {
            game.update(cx, |game, cx| {
                game.set_tab_active(true, active);
                cx.notify();
            });
        }
        // Split-off viewports are inside this tab too.
        for extra in self.extra_viewports.live() {
            if let Some(panel) = extra.panel.upgrade() {
                panel.update(cx, |panel, cx| panel.set_editor_tab_active(active, cx));
            }
        }
    }
}

impl Focusable for LevelEditorPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.confirm
            .focus_handle(cx)
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl EventEmitter<ui_common::panel::PanelEvent> for LevelEditorPanel {}

impl EventEmitter<PanelEvent> for LevelEditorPanel {}

impl Render for LevelEditorPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Outermost cached view in the level editor. Its rebuild scope contains
        // every nested one, so if this tracks the draw count the whole tree is
        // being walked every frame no matter how well the panels below cache.
        gpui::render_stats::count("level editor root: render");
        let _t = gpui::render_stats::scope("level editor root: render");

        // Initialize workspace on first render
        self.initialize_workspace(window, cx);
        ai_sessions::mark_shown(&self.shared_state);
        if window.is_window_active() {
            self._playback_host.shown();
        }

        // Play requested without a window (the AI tools).
        if self.shared_state.read().play.pie.play_requested {
            self.shared_state.write().play.pie.play_requested = false;
            self.on_play_scene(&PlayScene, window, cx);
        }

        // Why a command did nothing (Delete with sub-objects selected).
        let notice = self.shared_state.try_write().and_then(|mut state| {
            let scene = &mut state.scene;
            let notice = scene.pending_notice.take();
            notice.or_else(|| scene.write_failure.lock().take())
        });
        if let Some(notice) = notice {
            window.push_notification(Notification::warning(notice), cx);
        }

        let ask = self
            .shared_state
            .try_write()
            .and_then(|mut state| state.scene.pending_ask.take());
        if let Some(ask) = ask {
            self.on_file_changed(ask, window, cx);
        }

        if let Some(offer) = self.pending_recovery.take() {
            self.ask_to_restore(offer, window, cx);
        }

        if let Some(warning) = self.pending_static_drag_warning.take() {
            if self.warned_static_drags.insert(warning.object_id.clone()) {
                let name = if warning.object_name.is_empty() {
                    warning.object_id.clone()
                } else {
                    warning.object_name.clone()
                };
                window.push_notification(
                    Notification::warning(format!(
                        "'{name}' is marked {:?}, so its cached shadow stays where it was. \
                         Set its Movability to Movable if it is meant to move.",
                        warning.movability
                    ))
                    .title(format!("Moving a {:?} object", warning.movability)),
                    cx,
                );
            }
        }

        // Open/close the Play-In-Editor Game tab as the game starts/stops.
        // Guarded: a no-op unless the PiE tuple actually changed since the
        // last render that acted on it (see its doc).
        self.sync_game_tab(window, cx);

        // Reconcile the dock area with the active tool mode's layout.
        // Guarded: a no-op unless the active mode changed since the last
        // render that acted on it (see its doc).
        self.sync_mode_layout(window, cx);

        // NOTE: There is deliberately no per-render engine or panel work left
        // here. Selection/tool sync to Helio runs in the 50ms root-input
        // poller (spawned in `new_internal`), and every sub-panel invalidates
        // itself via its own frame pump. Render only builds this panel's own
        // element tree.

        // The selected mode's keys, bound in a context of its own.
        let (mode, context) = {
            let state = self.shared_state.read();
            let mode = state.editor.tool_mode_registry.selected_id();
            let extra = state
                .editor
                .tool_mode_registry
                .selected()
                .key_context(&state);
            (mode, format!("LevelEditor {extra}"))
        };
        let mut content = v_flex()
            .size_full()
            // NO BACKGROUND - allow transparency for viewport
            .key_context(context.trim())
            .track_focus(&self.focus_handle)
            // Scene operations
            .on_action(cx.listener(Self::on_new_scene))
            .on_action(cx.listener(Self::on_open_scene))
            .on_action(cx.listener(Self::on_save_scene))
            .on_action(cx.listener(Self::on_save_scene_as))
            .on_action(cx.listener(Self::on_split_into_regions))
            .on_action(cx.listener(Self::on_convert_to_one_file))
            // Transform tools - KEYBOARD: Q/W/E/R
            .on_action(cx.listener(Self::on_select_tool))
            .on_action(cx.listener(Self::on_move_tool))
            .on_action(cx.listener(Self::on_rotate_tool))
            .on_action(cx.listener(Self::on_scale_tool))
            // Toolbar actions
            .on_action(cx.listener(Self::on_set_tool_mode))
            .on_action(cx.listener(Self::on_run_tool_menu_item))
            .on_action(cx.listener(Self::on_set_viewport_debug_mode))
            .on_action(cx.listener(Self::on_set_transform_snap))
            .on_action(cx.listener(Self::on_split_viewports_half))
            .on_action(cx.listener(Self::on_split_viewports_quad))
            // Object operations
            .on_action(cx.listener(Self::on_add_object))
            .on_action(cx.listener(Self::on_add_object_of_type))
            .on_action(cx.listener(crate::extend::on_install_starter_content::<Self>))
            .on_action(cx.listener(crate::extend::on_cancel_starter_content::<Self>))
            .on_action(cx.listener(Self::on_delete_object))
            .on_action(cx.listener(Self::on_duplicate_object))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            // The shared Undo/Redo (Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z, Ctrl+Y;
            // the Edit menu): this level's history.
            .on_action(
                cx.listener(|this, _: &plugin_editor_api::Undo, window, cx| {
                    this.on_undo(&crate::ui::actions::Undo, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &plugin_editor_api::Redo, window, cx| {
                    this.on_redo(&crate::ui::actions::Redo, window, cx)
                }),
            )
            .on_action(cx.listener(Self::on_select_object))
            .on_action(cx.listener(Self::on_toggle_object_expanded))
            .on_action(cx.listener(Self::on_focus_selected))
            // View operations
            .on_action(cx.listener(Self::on_toggle_grid))
            .on_action(cx.listener(Self::on_toggle_wireframe))
            .on_action(cx.listener(Self::on_toggle_lighting))
            .on_action(cx.listener(Self::on_toggle_performance_overlay))
            .on_action(cx.listener(Self::on_toggle_camera_mode_selector))
            .on_action(cx.listener(Self::on_toggle_viewport_options))
            .on_action(cx.listener(Self::on_open_environment_config))
            .on_action(cx.listener(Self::on_open_high_res_screenshot))
            .on_action(cx.listener(Self::on_toggle_fps_graph_type))
            // Performance metrics toggles
            .on_action(cx.listener(Self::on_toggle_fps_graph))
            .on_action(cx.listener(Self::on_toggle_tps_graph))
            .on_action(cx.listener(Self::on_toggle_frame_time_graph))
            .on_action(cx.listener(Self::on_toggle_memory_graph))
            .on_action(cx.listener(Self::on_toggle_draw_calls_graph))
            .on_action(cx.listener(Self::on_toggle_vertices_graph))
            .on_action(cx.listener(Self::on_toggle_input_latency_graph))
            .on_action(cx.listener(Self::on_toggle_ui_consistency_graph))
            // Play/Edit mode
            .on_action(cx.listener(Self::on_play_scene))
            .on_action(cx.listener(Self::on_stop_scene))
            // Camera modes
            .on_action(cx.listener(Self::on_perspective_view))
            .on_action(cx.listener(Self::on_orthographic_view))
            .on_action(cx.listener(Self::on_top_view))
            .on_action(cx.listener(Self::on_front_view))
            .on_action(cx.listener(Self::on_side_view))
            // The active tool mode has the keys first. Registered before the
            // shortcuts below, which a consumed key never reaches.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.is_held || !this.has_editor_keys(window, cx) {
                    return;
                }
                let key = &event.keystroke;
                let consumed = if key.key == "escape" && !key.modifiers.modified() {
                    this.mode_takes_command(crate::tool_modes::EditorCommand::Cancel, cx)
                } else {
                    this.mode_takes_key(key, cx) || this.key_enters_mode(key, cx)
                };
                if consumed {
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, window, cx| {
                if this.has_editor_keys(window, cx) {
                    this.mode_key_released(&event.keystroke, cx);
                }
            }))
            // Conventional tool shortcuts; camera navigation owns keys during capture.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                // Ignore repeats so releasing RMB while a movement key is still
                // held cannot unexpectedly switch tools.
                if !this.has_editor_keys(window, cx)
                    || event.is_held
                    || window.pressed_mouse_button().is_some()
                    || event.keystroke.modifiers.control
                    || event.keystroke.modifiers.alt
                    || event.keystroke.modifiers.shift
                    || event.keystroke.modifiers.platform
                    || event.keystroke.modifiers.function
                {
                    return;
                }

                match event.keystroke.key.as_ref() {
                    "escape" => {
                        // Update UI state unconditionally — always clear GPUI selection.
                        this.shared_state.write().scene.select_object(None);
                        // Mailbox, not `gpu_engine.lock()` -- `queue_deselect`
                        // was already just an atomic-flag write internally;
                        // the lock here was pure incidental overhead from the
                        // wrapper shape, not a real dependency.
                        if let Some(mailbox) = &this.helio_mailbox {
                            mailbox.queue_deselect();
                        }
                        cx.notify();
                    }
                    // Tool selection — call handlers directly to avoid action-dispatch drift.
                    "q" => this.on_select_tool(&SelectTool, window, cx),
                    "w" => this.on_move_tool(&MoveTool, window, cx),
                    "e" => this.on_rotate_tool(&RotateTool, window, cx),
                    "r" => this.on_scale_tool(&ScaleTool, window, cx),
                    "space" => {
                        let current_tool = this.shared_state.read().editor.current_tool;
                        match current_tool {
                            TransformTool::Select | TransformTool::Scale => {
                                this.on_move_tool(&MoveTool, window, cx)
                            }
                            TransformTool::Move => this.on_rotate_tool(&RotateTool, window, cx),
                            TransformTool::Rotate => this.on_scale_tool(&ScaleTool, window, cx),
                        }
                    }
                    "f" => this.on_focus_selected(&FocusSelected, window, cx),
                    "x" => {
                        {
                            let mut state = this.shared_state.write();
                            let world = !state.editor.world_gizmo;
                            state.editor.set_world_gizmo(world);
                        }
                        this.notify_tool_views(cx);
                    }
                    _ => {}
                }
            }))
            // Ctrl/Cmd+A selects everything in the scene; with Shift, every
            // object with the same settings as the selection, wherever it is
            // (the handler above ignores modified keys).
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let modifiers = &event.keystroke.modifiers;
                if !event.keystroke.key.eq_ignore_ascii_case("a")
                    || !(modifiers.control || modifiers.platform)
                    || modifiers.alt
                    || event.is_held
                    || !this.focus_handle.contains_focused(window, cx)
                {
                    return;
                }
                if modifiers.shift {
                    crate::ui::selection::select(
                        &mut this.shared_state.write(),
                        crate::ui::selection::SelectOp::Similar(
                            crate::ui::selection::Similarity::Settings,
                        ),
                    );
                } else {
                    crate::ui::selection::select(
                        &mut this.shared_state.write(),
                        crate::ui::selection::SelectOp::All,
                    );
                }
                this.sync_gizmo_to_helio();
                cx.stop_propagation();
                cx.notify();
            }))
            // Additional keyboard shortcuts for Alt+Up/Down (object reordering)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                // Only respond if Alt key is pressed and this panel or any child has focus
                if !this.focus_handle.contains_focused(window, cx) || !event.keystroke.modifiers.alt
                {
                    return;
                }

                match event.keystroke.key.as_ref() {
                    "up" => {
                        // Move selected object up in hierarchy
                        let selected = this.shared_state.read().scene.selected_object();
                        if let Some(id) = selected {
                            let mut state = this.shared_state.write();
                            let neighbor = crate::core::commands::object::sibling_neighbor(
                                &state.scene.world(),
                                &id,
                                true,
                            );
                            if let Some(other) = neighbor {
                                crate::core::commands::execute_command(
                                    &mut state,
                                    crate::core::commands::SceneCommand::SwapSiblings { id, other },
                                );
                            }
                            cx.notify();
                        }
                    }
                    "down" => {
                        // Move selected object down in hierarchy
                        let selected = this.shared_state.read().scene.selected_object();
                        if let Some(id) = selected {
                            let mut state = this.shared_state.write();
                            let neighbor = crate::core::commands::object::sibling_neighbor(
                                &state.scene.world(),
                                &id,
                                false,
                            );
                            if let Some(other) = neighbor {
                                crate::core::commands::execute_command(
                                    &mut state,
                                    crate::core::commands::SceneCommand::SwapSiblings { id, other },
                                );
                            }
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }))
            .child(
                // Toolbar at the top. Cached: this panel is marked dirty on
                // every frame the viewport publishes, but the toolbar only
                // needs to rebuild when its own state changes.
                AnyView::from(self.toolbar.clone()).cached(ToolbarView::cache_style()),
            )
            .child(
                // Workspace with draggable panels
                if let Some(ref workspace) = self.workspace {
                    workspace.clone().into_any_element()
                } else {
                    div().child("Loading workspace...").into_any_element()
                },
            );
        for shortcut in crate::extend::mode_shortcuts(mode.0) {
            let panel = cx.entity();
            content = content.on_boxed_action(&*(shortcut.action)(), move |_, window, cx| {
                panel.update(cx, |this, cx| this.run_mode_shortcut(shortcut, window, cx));
            });
        }
        self.confirm.wrap(content)
    }
}

impl LevelEditorPanel {
    /// Keep this level's undo history in the host's `UndoService`: one
    /// history per level file, shared by every view of it. The
    /// edits made so far are kept.
    pub fn set_undo_service(&mut self, service: plugin_editor_api::UndoService) {
        self.shared_state.write().scene.set_undo_service(service);
    }
}
