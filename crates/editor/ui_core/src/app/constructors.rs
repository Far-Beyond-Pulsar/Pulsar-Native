//! Constructor methods for PulsarApp
//!
//! The public `new*` constructors all funnel into [`PulsarApp::new_internal`],
//! which is a short list of named steps defined in `construction.rs` (and
//! `command_palette_setup.rs` for the palette).

use editor_task_queue::TaskDescription;
use engine_fs::editor_lock::EditorClaim;
use gpui::{Context, Task, Window};
use rust_i18n::t;
use std::path::PathBuf;
use ui::{notification::Notification, ContextModal as _};

use super::command_palette_setup::register_command_palette;
use super::construction::{
    build_center_dock, build_drawers, connect_language_servers, create_dock_area,
    create_plugin_manager, finish_construction, install_docks, persistent_center_tabs,
    publish_component_event_catalog, publish_project_path, register_drawer_windows,
    spawn_multiuser_refresh, subscribe_drawer_events, sync_file_types_into_drawer,
    sync_project_into_drawers, watch_task_queue,
};
use super::PulsarApp;

impl PulsarApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_internal(None, true, window, cx)
    }

    pub fn new_with_project(
        project_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        tracing::debug!(
            "PulsarApp::new_with_project called with path: {:?}",
            project_path
        );
        Self::new_internal(Some(project_path), true, window, cx)
    }

    /// Builds the app by running the steps in `construction.rs` in order; the
    /// order matters (each step's doc names what it depends on).
    pub(super) fn new_internal(
        project_path: Option<PathBuf>,
        create_level_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let t_total = std::time::Instant::now();
        tracing::info!("[PulsarApp] new_internal start");

        publish_component_event_catalog(cx);

        // Dock area, then the project path BEFORE the level editor is built.
        let dock_area = create_dock_area(window, cx);
        let weak_dock = dock_area.downgrade();
        publish_project_path(project_path.as_deref());

        let center_dock_item = build_center_dock(create_level_editor, &weak_dock, window, cx);
        let center_tabs = persistent_center_tabs(&center_dock_item, cx);
        // The tab area an MCP client's `editor_open_file` opens editors into.
        super::mcp_tools::set_open_target(
            center_tabs.clone(),
            dock_area.clone(),
            window.window_handle(),
            cx,
        );
        ui_common::file_tabs::install(super::file_tabs::DockTabs, window.window_handle(), cx);
        install_docks(&dock_area, center_dock_item, &center_tabs, window, cx);

        // Store project_path before moving it
        let has_project = project_path.is_some();

        let drawers = build_drawers(project_path.as_ref(), window, cx);
        register_drawer_windows(&drawers, cx);

        // Script problems from Play-in-Editor join the
        // language server's in the problems panel.
        super::script_problems::watch(drawers.problems_drawer.clone(), cx);
        // Performance, project and editor findings, and the plugins' checks.
        super::findings::watch(cx);
        announce_crash_report(window, cx);
        announce_survived_panics(window, cx);

        subscribe_drawer_events(
            &drawers.file_manager_drawer,
            &drawers.problems_drawer,
            window,
            cx,
        );
        let language_servers = connect_language_servers(project_path.as_ref(), window, cx);
        super::class_problems::watch(
            drawers.problems_drawer.clone(),
            &language_servers,
            project_path.clone(),
            cx,
        );

        // Initialize palette manager global
        ui_common::command_palette::PaletteManager::init(cx);

        let t_plugins = std::time::Instant::now();
        let (plugin_manager, plugins_staged) = create_plugin_manager(&language_servers, t_plugins);

        let multiuser_refresh_task = spawn_multiuser_refresh(cx);
        let editor_claim = project_path
            .clone()
            .map(|path| claim_project(path, window, cx));

        let mut app = Self {
            state: crate::app::state::AppState {
                dock_area,
                project_path,
                file_manager_drawer: drawers.file_manager_drawer,
                chrome: Default::default(),
                problems_drawer: drawers.problems_drawer,
                type_debugger_drawer: drawers.type_debugger_drawer,
                task_queue_watch: None,
                shown_task_count: Default::default(),
                center_tabs,
                preview_tab_panels: Vec::new(),
                language_servers,
                shown_welcome_notification: false,
                command_palette_open: false,
                command_palette_id: None,
                command_palette: None,
                command_palette_view: None,
                open_requests: 0,
                project_switcher_open: false,
                project_switcher_view: None,
                focus_handle: cx.focus_handle(),
                navigation: Default::default(),
                nav_sidebar: drawers.nav_sidebar,
                nav_overlay: drawers.nav_overlay,
                status_bar: drawers.status_bar,
                read_only_banner: drawers.read_only_banner,
                _editor_claim: editor_claim,
                _multiuser_refresh_task: Some(multiuser_refresh_task),
                layout_persist: false,
                layout_slot: None,
                window_bounds: None,
                window_restore_bounds: None,
                layout_ready: false,
                layout_save_task: None,
                layout_write: None,
                layout_write_pending: None,
                layout_dormant: Vec::new(),
                layout_window: None,
                layout_closing: false,
                layout_popouts: Default::default(),
                layout_ghosts: Vec::new(),
                diagnostic_reads: Default::default(),
                radial: super::radial_menu::RadialHost::new(cx),
            },
        };

        super::event_handlers::show_current_diagnostics(&mut app, cx);
        app.state.task_queue_watch = Some(watch_task_queue(cx));
        sync_file_types_into_drawer(&mut app, cx);
        if has_project {
            sync_project_into_drawers(&mut app, cx);
        }

        // Update Discord presence with initial tab if project is loaded
        if has_project && create_level_editor {
            app.update_discord_presence(cx);
        }

        super::session::spawn(window, cx);
        register_command_palette(&mut app, window, cx);

        // Global so pickers in utility windows and popped-out panels can
        // reveal assets in their project's main editor window.
        let editor = cx.weak_entity();
        let editor_window = window.window_handle();
        gpui::App::on_action(cx, move |action: &plugin_editor_api::RevealAsset, cx| {
            // A picker in the Properties panel dispatches this from a click
            // while the app entity can already be mid-update, and a nested
            // update of it panics. The reveal runs once that update ends.
            let action = action.clone();
            let editor = editor.clone();
            cx.defer(move |cx| {
                let _ = editor.update(cx, |app, cx| {
                    if action.project_root.is_some()
                        && action.project_root != app.state.project_path
                    {
                        return;
                    }
                    let revealed_in_sidebar = super::nav_sidebar::enabled()
                        && app.state.nav_sidebar.update(cx, |sidebar, cx| {
                            sidebar.reveal_in_content(&action.path, cx)
                        });
                    if revealed_in_sidebar {
                        // The app already owns the update. Saving from the sidebar
                        // would try to borrow the app again.
                        app.state.chrome.drawer_open = false;
                        app.schedule_layout_save(cx);
                    } else {
                        app.state
                            .file_manager_drawer
                            .update(cx, |drawer, cx| drawer.reveal(action.path.clone(), cx));
                        app.state.chrome.drawer_open = true;
                    }
                    cx.notify();
                    if cx.active_window().map(|window| window.window_id())
                        != Some(editor_window.window_id())
                    {
                        cx.defer(move |cx| {
                            let _ =
                                editor_window.update(cx, |_, window, _| window.activate_window());
                        });
                    }
                });
            });
        });

        tracing::info!(
            "[PulsarApp] new_internal total: {}ms",
            t_total.elapsed().as_millis()
        );

        finish_construction(
            &mut app,
            plugin_manager,
            plugins_staged,
            has_project,
            window,
            cx,
        );

        app
    }

    /// Get the current workspace root
    pub fn workspace_root(&self) -> Option<&PathBuf> {
        self.state.project_path.as_ref()
    }
}

/// Hold the project's editor lock for as long as the returned task is kept,
/// and say so when another editor process has the project open.
fn claim_project(project: PathBuf, window: &mut Window, cx: &mut Context<PulsarApp>) -> Task<()> {
    struct OpenElsewhere;
    const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
    cx.spawn_in(window, async move |this, cx| {
        let claim = cx
            .background_executor()
            .spawn(async move {
                let description = TaskDescription::foreground("Look for another editor", "project");
                editor_task_queue::scope(description, |_| {
                    Ok::<_, String>(EditorClaim::take(&project))
                })
            })
            .await;
        let Ok(mut claim) = claim else {
            return;
        };
        if claim.warn() {
            let told = this.update_in(cx, |_, window, cx| {
                window.push_notification(
                    Notification::warning(
                        t!("Notification.Message.ProjectOpenElsewhere").to_string(),
                    )
                    .id::<OpenElsewhere>()
                    .title(t!("Notification.Title.ProjectOpenElsewhere").to_string())
                    .autohide(false),
                    cx,
                );
            });
            if told.is_err() {
                return;
            }
        }
        while claim.is_waiting() {
            cx.background_executor().timer(LOOK_EVERY).await;
            claim = cx
                .background_executor()
                .spawn(async move {
                    claim.retry();
                    claim
                })
                .await;
        }
        // The claim lives until the window drops this task.
        std::future::pending::<()>().await;
        drop(claim);
    })
}

/// Say once that an earlier run left a crash report; the Problems panel has
/// it. Deferred: the window's root, which holds notifications, is made after
/// this view.
fn announce_crash_report(window: &mut Window, cx: &mut Context<PulsarApp>) {
    if !engine_fs::crash_reports::take_announcement() {
        return;
    }
    window.defer(cx, |window, cx| {
        window.push_notification(
            Notification::warning(t!("Notification.Message.CrashReport").to_string())
                .title(t!("Notification.Title.CrashReport").to_string()),
            cx,
        );
    });
}

/// Say that something panicked and the editor went on, whenever it happens;
/// the Problems panel has the report.
fn announce_survived_panics(window: &mut Window, cx: &mut Context<PulsarApp>) {
    struct SurvivedPanic;
    const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
    cx.spawn_in(window, async move |this, cx| loop {
        cx.background_executor().timer(LOOK_EVERY).await;
        let told = this.update_in(cx, |_, window, cx| {
            if !engine_fs::crash_reports::take_panic_announcement() {
                return;
            }
            window.push_notification(
                Notification::error(t!("Notification.Message.SurvivedPanic").to_string())
                    .id::<SurvivedPanic>()
                    .title(t!("Notification.Title.SurvivedPanic").to_string())
                    .autohide(false),
                cx,
            );
        });
        if told.is_err() {
            return;
        }
    })
    .detach();
}
