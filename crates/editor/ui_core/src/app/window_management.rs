//! Window management - opens windows via the PulsarWindow trait system.
//!
//! Each method is a single call. Window size, chrome, and construction logic live
//! in the respective window crate''s `PulsarWindow` impl - not here.

use gpui::{AppContext as _, Context, UpdateGlobal, Window};
use rust_i18n::t;
use ui::dock::DockPlacement;
use ui::notification::Notification;
use ui::ContextModal as _;
use ui_common::PulsarWindowExt as _;
use window_manager::WindowRegistry;

use super::PulsarApp;

impl PulsarApp {
    pub(super) fn toggle_drawer(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.chrome.drawer_docked || super::nav_sidebar::enabled() {
            // The unified sidebar's content tree replaces the file drawer.
            return;
        }
        self.state.chrome.drawer_open = !self.state.chrome.drawer_open;
        cx.notify();
    }

    /// Close the file manager drawer
    pub(super) fn close_drawer(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.state.chrome.drawer_open = false;
        cx.notify();
    }

    /// Open the file manager drawer (respects suppress_drawer_for_drag flag)
    pub(super) fn open_drawer(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if super::nav_sidebar::enabled() {
            return;
        }
        if !self.state.chrome.suppress_drawer_for_drag {
            self.state.chrome.drawer_open = true;
            cx.notify();
        }
    }

    pub(super) fn toggle_problems(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        WindowRegistry::update_global(cx, |reg, cx| reg.open("ProblemsWindow", cx));
    }

    pub(super) fn toggle_type_debugger(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        WindowRegistry::update_global(cx, |reg, cx| reg.open("TypeDebuggerWindow", cx));
    }

    /// Open the editor tool `id` (`ui_common::editor_tools`) and light its
    /// status-bar button; a second click on a lit button only unlights it
    /// (the tool's window is its own).
    pub(super) fn toggle_editor_tool(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tool) = ui_common::editor_tools::editor_tools()
            .into_iter()
            .find(|tool| tool.id == id)
        else {
            tracing::warn!("No editor tool '{id}' is registered");
            return;
        };
        if !self.state.chrome.open_tools.remove(tool.id) {
            self.state.chrome.open_tools.insert(tool.id);
            (tool.open)(window, cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_multiplayer(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        WindowRegistry::update_global(cx, |reg, cx| reg.open("MultiplayerWindow", cx));
    }

    pub(super) fn toggle_agent_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.dock_area.update(cx, |dock, cx| {
            dock.toggle_dock(DockPlacement::Left, window, cx);
        });
        cx.notify();
    }

    pub(super) fn toggle_plugin_manager(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        WindowRegistry::update_global(cx, |reg, cx| reg.open("PluginManagerWindow", cx));
    }

    /// Open the project at `project`: here if this editor has none yet, else in
    /// an editor of its own.
    pub(super) fn open_other_project(
        &mut self,
        project: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::project_switcher::{open_in_new_process, switch_to, Switch};

        match switch_to(self.state.project_path.as_deref(), &project) {
            Switch::Nothing => {}
            Switch::NewProcess => {
                if let Err(error) = open_in_new_process(&project) {
                    tracing::error!("Could not start another editor: {error}");
                    let message = t!("Notification.Message.SecondEditorFailed", error = error);
                    window.push_notification(Notification::error(message.to_string()), cx);
                }
            }
            Switch::Here => {
                let this_window = window.window_handle();
                let on_complete: std::sync::Arc<
                    dyn Fn(std::path::PathBuf, &mut gpui::App) + Send + Sync,
                > = std::sync::Arc::new(move |path, cx| {
                    crate::PulsarRoot::open(path, cx);
                    // Closed only after the editor of the project has opened.
                    let _ = cx.update_window(this_window, |_, window, _| window.remove_window());
                });
                cx.defer(move |cx| {
                    ui_loading_screen::open_checked(project, on_complete, false, cx).detach()
                });
            }
        }
    }

    pub(super) fn toggle_project_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.project_switcher_open {
            use ui_common::command_palette::GenericPalette;

            let delegate = crate::project_switcher::ProjectSwitcherDelegate::new();
            let view = cx.new(|cx| GenericPalette::new(delegate, window, cx));
            crate::project_switcher::load_recent_projects(
                &view,
                crate::project_switcher::RecentProjectsList::get_recent_projects_path(),
                cx,
            );

            let view_for_dismiss = view.clone();
            cx.subscribe_in(
                &view,
                window,
                move |this, _, _: &gpui::DismissEvent, window, cx| {
                    let selected = view_for_dismiss.update(cx, |palette, _| {
                        palette.delegate_mut().selected_project.take()
                    });

                    if let Some(selected) = selected {
                        this.open_other_project(selected.path.into(), window, cx);
                    }

                    this.state.project_switcher_open = false;
                    this.state.project_switcher_view = None;
                    this.state.focus_handle.focus(window, cx);
                    cx.notify();
                },
            )
            .detach();

            self.state.project_switcher_open = true;
            self.state.project_switcher_view = Some(view);
        } else {
            self.state.project_switcher_open = false;
            self.state.project_switcher_view = None;
        }

        cx.notify();
    }
}
