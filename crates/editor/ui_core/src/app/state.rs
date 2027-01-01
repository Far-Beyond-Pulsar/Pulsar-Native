//! Application state structure

use gpui::{Entity, FocusHandle, Task};
use std::path::PathBuf;
use ui::dock::{DockArea, TabPanel};
use ui_common::command_palette::{GenericPalette, Palette, PaletteId, PaletteViewDelegate};
use ui_file_manager::FileManagerDrawer;
use ui_problems::ProblemsDrawer;
use ui_type_debugger::TypeDebuggerDrawer;

/// Core application state
pub struct AppState {
    /// Hold-Tab radial quick-action menu.
    pub radial: super::radial_menu::RadialHost,

    // Dock system
    pub dock_area: Entity<DockArea>,
    pub center_tabs: Entity<TabPanel>,

    // Project management
    pub project_path: Option<PathBuf>,

    // Drawers
    pub file_manager_drawer: Entity<FileManagerDrawer>,
    pub chrome: super::chrome::ChromeState,
    pub problems_drawer: Entity<ProblemsDrawer>,
    pub type_debugger_drawer: Entity<TypeDebuggerDrawer>,
    pub task_queue_watch: Option<ui_common::ui_tick::UiTick>,
    /// The task count the footer last drew.
    pub shown_task_count: std::cell::Cell<usize>,

    /// Tab panels that already have preview callbacks and event handlers.
    pub preview_tab_panels: Vec<gpui::EntityId>,

    // Note: PluginManager is now globally accessible via plugin_manager::global()

    // Language servers (the footer, the editors and the diagnostics read them)
    pub language_servers: Entity<pulsar_lsp::LanguageServers>,

    // Notifications
    pub shown_welcome_notification: bool,

    // Command Palette
    pub command_palette_open: bool,
    pub command_palette_id: Option<PaletteId>,
    pub command_palette: Option<Entity<Palette>>,
    pub command_palette_view: Option<Entity<GenericPalette<PaletteViewDelegate>>>,

    /// Counts requests to open a path: one that has to ask the disk first is
    /// dropped when a newer one came in meanwhile.
    pub open_requests: u64,

    // Project Switcher
    pub project_switcher_open: bool,
    pub project_switcher_view: Option<Entity<crate::project_switcher::ProjectSwitcherView>>,

    // Focus management
    pub focus_handle: FocusHandle,

    /// Holds this window's claim on the project (`engine_fs::editor_lock`):
    /// released with the window.
    pub _editor_claim: Option<Task<()>>,

    // Multiuser status refresh listener, held so it keeps running
    pub _multiuser_refresh_task: Option<Task<()>>,

    // Git auto-fetch listener for the primary project window

    // Dock layout persistence (see `layout`)
    /// This window saves and restores the project layout.
    pub layout_persist: bool,
    /// The layout slot of this window within its project (see `layout::store`).
    pub layout_slot: Option<u32>,
    /// Last known window geometry, saved with the layout.
    pub window_bounds: Option<gpui::WindowBounds>,
    /// The last windowed (not maximized / fullscreen) bounds: the size to
    /// return to when leaving those states.
    pub window_restore_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    /// The saved layout has been restored (or there was none); saving is safe.
    pub layout_ready: bool,
    /// Pending debounced save; dropping it cancels the save.
    pub layout_save_task: Option<Task<()>>,
    /// The layout file write in flight (off the UI thread), and the newest layout
    /// saved while it ran: written when it ends, so writes keep their order.
    pub layout_write: Option<Task<()>>,
    pub layout_write_pending: Option<Box<dyn FnOnce() -> std::io::Result<()> + Send>>,
    /// Saved tabs this session could not rebuild (plugin not loaded); written
    /// back on every save so they are not lost. See `layout::dormant`.
    pub layout_dormant: Vec<super::layout::DormantLeaf>,
    /// This window's handle, to tell which pop-outs it owns.
    pub layout_window: Option<gpui::AnyWindowHandle>,
    /// The window is closing: the final layout was written and nothing may
    /// overwrite it (pop-outs close with it and must not be erased).
    pub layout_closing: bool,
    /// Pop-outs opened from this window, each with the last windowed bounds it
    /// had (what a maximized one returns to).
    pub layout_popouts: std::collections::HashMap<gpui::AnyWindowHandle, super::layout::PopoutNote>,
    /// Saved pop-outs that opened nothing because all their tabs are dormant;
    /// written back (empty) while a dormant tab still refers to them.
    pub layout_ghosts: Vec<super::layout::SavedPopout>,

    /// Diagnostics on their way to the Problems drawer, by source: files
    /// their quick fixes edit are being read. A newer set of a source drops
    /// the older one.
    pub diagnostic_reads: std::collections::HashMap<String, gpui::Task<()>>,

    // Navigation history
    pub navigation: super::navigation::NavigationHistory,

    /// Unified left sidebar, drawn as its own cached view.
    pub nav_sidebar: gpui::Entity<super::nav_sidebar::NavSidebar>,
    /// The sidebar's drawer while it is open over the editor on hover.
    pub nav_overlay: gpui::Entity<super::nav_sidebar::NavSidebarOverlay>,
    /// The footer, drawn as its own cached view. Background status updates
    /// notify it, not the app.
    pub status_bar: gpui::Entity<super::status_bar::StatusBar>,
    /// Shown while this copy of a multi-user project may not be changed.
    pub read_only_banner: gpui::Entity<ui_session_sync::ReadOnlyBanner>,
}

impl AppState {
    pub fn push_navigation(&mut self, path: PathBuf) {
        self.navigation.visit(path);
    }

    pub fn go_back(&mut self) -> Option<PathBuf> {
        self.navigation.back()
    }

    pub fn go_forward(&mut self) -> Option<PathBuf> {
        self.navigation.forward()
    }
}
