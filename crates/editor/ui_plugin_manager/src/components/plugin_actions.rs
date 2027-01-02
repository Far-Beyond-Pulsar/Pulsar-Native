//! The buttons on a plugin's page: Settings (its own pages in the settings
//! window) and Install (its missing language server, when its spec offers a
//! managed install).

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, AnyElement, App, Context, Corner, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _,
};
use pulsar_lsp::{LanguageServers, ServerId, ServerStatus};
use rust_i18n::t;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::PopupMenuItem,
    spinner::Spinner,
    ActiveTheme as _, IconName, Sizable as _,
};
use ui_common::language_server_install;
use ui_settings::{plugin_page_title, WindowKind};

use crate::model::Entry;
use crate::screen::PluginManagerWindow;

/// The settings window a button opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsWindow {
    Editor,
    Project,
}

impl SettingsWindow {
    fn open(self, page: String, cx: &mut App) {
        match self {
            Self::Editor => ui_settings::EditorSettingsWindow::open_page(&page, cx),
            Self::Project => {
                let project = engine_state::get_project_path().map(PathBuf::from);
                ui_settings::ProjectSettingsWindow::open_page(project, page, cx);
            }
        }
    }
}

/// What the Settings button does for a plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsAction {
    /// The plugin has no settings in either window.
    #[default]
    None,
    /// One window has a page: the button opens it directly.
    Open(SettingsWindow, String),
    /// Both windows have a page: the button opens a menu, Editor Settings
    /// first.
    Choose { editor: String, project: String },
}

impl SettingsAction {
    fn of(editor: Option<String>, project: Option<String>) -> Self {
        match (editor, project) {
            (None, None) => Self::None,
            (Some(page), None) => Self::Open(SettingsWindow::Editor, page),
            (None, Some(page)) => Self::Open(SettingsWindow::Project, page),
            (Some(editor), Some(project)) => Self::Choose { editor, project },
        }
    }

    pub(crate) fn for_plugin(id: &str) -> Self {
        Self::of(
            plugin_page_title(WindowKind::Editor, id),
            plugin_page_title(WindowKind::Project, id),
        )
    }

    fn menu(&self) -> Vec<(SettingsWindow, &str)> {
        match self {
            Self::Choose { editor, project } => vec![
                (SettingsWindow::Editor, editor.as_str()),
                (SettingsWindow::Project, project.as_str()),
            ],
            _ => Vec::new(),
        }
    }
}

/// What a plugin's page shows for a missing language server.
#[derive(Clone, Debug, PartialEq)]
enum InstallState {
    /// Missing, and its spec offers a managed install.
    Install,
    /// An install is running: the progress text the server reports.
    Installing { progress: String },
    /// The last install failed: its message, and Try again.
    Failed { message: String },
}

/// The install state of a server from what it reports in memory, or `None`
/// when the page shows nothing for it. `has_installer` is whether its spec
/// offers a managed install at all.
fn install_state(
    status: &ServerStatus,
    detail: &str,
    installing: bool,
    install_failure: Option<&str>,
    has_installer: bool,
) -> Option<InstallState> {
    if !has_installer {
        return None;
    }
    if installing {
        return Some(InstallState::Installing {
            progress: detail.to_owned(),
        });
    }
    if matches!(status, ServerStatus::Missing(_)) {
        return Some(match install_failure {
            Some(message) => InstallState::Failed {
                message: message.to_owned(),
            },
            None => InstallState::Install,
        });
    }
    None
}

/// The server and state a plugin page acts on.
struct PluginInstall {
    id: ServerId,
    state: InstallState,
}

/// The first actionable language server of plugin `entry`, read from the
/// service in memory; nothing is probed.
fn plugin_install(
    entry: &Entry,
    servers: &Entity<LanguageServers>,
    cx: &App,
) -> Option<PluginInstall> {
    let service = servers.read(cx);
    let mut found = None;
    for server in service.servers() {
        let server = server.read(cx);
        let owned = pulsar_plugins::plugin_of(server.language().origin)
            .is_some_and(|descriptor| descriptor.id == entry.id);
        if !owned {
            continue;
        }
        let Some(state) = install_state(
            server.status(),
            server.detail(),
            server.is_installing(),
            server.install_failure(),
            server.installer().is_some(),
        ) else {
            continue;
        };
        let candidate = PluginInstall {
            id: server.id().clone(),
            state,
        };
        // An install already running is the one to show; otherwise the first
        // missing or failed server.
        let active = matches!(candidate.state, InstallState::Installing { .. });
        if found.is_none() || active {
            found = Some(candidate);
            if active {
                break;
            }
        }
    }
    found
}

/// The Install, progress or failure control for `entry`, if it has one.
fn render_install(
    entry: &Entry,
    servers: &Entity<LanguageServers>,
    cx: &mut Context<PluginManagerWindow>,
) -> Option<AnyElement> {
    let install = plugin_install(entry, servers, cx)?;
    let control = match install.state {
        InstallState::Install => install_button(
            SharedString::from(format!("plugin-install-{}", entry.id)),
            t!("PluginActions.Install").to_string(),
            install.id,
            servers.clone(),
        )
        .into_any_element(),
        InstallState::Installing { progress } => h_flex()
            .items_center()
            .gap_2()
            .child(Spinner::new().small().color(cx.theme().primary))
            .when(!progress.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(progress),
                )
            })
            .into_any_element(),
        InstallState::Failed { message } => h_flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .max_w(px(280.))
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(message),
            )
            .child(install_button(
                SharedString::from(format!("plugin-install-retry-{}", entry.id)),
                t!("PluginActions.TryAgain").to_string(),
                install.id,
                servers.clone(),
            ))
            .into_any_element(),
    };
    Some(control)
}

/// A button asking the shared install question, then running the install.
fn install_button(
    key: SharedString,
    label: String,
    id: ServerId,
    servers: Entity<LanguageServers>,
) -> impl IntoElement {
    let selector = key.to_string();
    let button = Button::new(key)
        .small()
        .primary()
        .icon(IconName::Download)
        .label(label)
        .on_click(move |_, window, cx| {
            let (servers, id) = (servers.clone(), id.clone());
            let Some(confirmation) = language_server_install::confirmation(&servers, &id, cx)
            else {
                return;
            };
            confirmation.ask_window(window, cx, move |_, cx| {
                language_server_install::run_install(&servers, &id, cx);
            });
        });
    div()
        .flex()
        .debug_selector(move || selector.clone())
        .child(button)
}

/// The Settings button for `entry`, or `None` when it has no settings.
fn render_settings(entry: &Entry, settings: &SettingsAction) -> Option<AnyElement> {
    let button = Button::new(SharedString::from(format!("plugin-settings-{}", entry.id)))
        .small()
        .icon(IconName::Settings)
        .label(t!("PluginActions.Settings").to_string());
    let element = match settings {
        SettingsAction::None => return None,
        SettingsAction::Open(window, page) => {
            let (window, page) = (*window, page.clone());
            button
                .on_click(move |_, _, cx| window.open(page.clone(), cx))
                .into_any_element()
        }
        SettingsAction::Choose { .. } => {
            let action = settings.clone();
            button
                .dropdown_caret(true)
                .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                    action
                        .menu()
                        .into_iter()
                        .fold(menu, |menu, (window, page)| {
                            let page = page.to_owned();
                            let label = match window {
                                SettingsWindow::Editor => t!("PluginActions.EditorSettings"),
                                SettingsWindow::Project => t!("PluginActions.ProjectSettings"),
                            };
                            menu.item(
                                PopupMenuItem::new(label.to_string())
                                    .on_click(move |_, _, cx| window.open(page.clone(), cx)),
                            )
                        })
                })
                .into_any_element()
        }
    };
    Some(element)
}

/// The actions of `entry`'s page: its missing language server's Install
/// control (when it has one) and its Settings button (when it has settings),
/// or `None` when it has neither.
pub(crate) fn render(
    entry: &Entry,
    settings: &SettingsAction,
    servers: &Entity<LanguageServers>,
    cx: &mut Context<PluginManagerWindow>,
) -> Option<AnyElement> {
    let install = render_install(entry, servers, cx);
    let settings = render_settings(entry, settings);
    if install.is_none() && settings.is_none() {
        return None;
    }
    Some(
        h_flex()
            .items_center()
            .gap_2()
            .children(install)
            .children(settings)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_open_directly_or_offer_both_windows() {
        let action = |editor: Option<&str>, project: Option<&str>| {
            SettingsAction::of(editor.map(str::to_owned), project.map(str::to_owned))
        };
        assert_eq!(action(None, None), SettingsAction::None);
        assert_eq!(
            action(None, Some("JSON")),
            SettingsAction::Open(SettingsWindow::Project, "JSON".into())
        );
        assert_eq!(action(Some("JSON"), Some("JSON")).menu().len(), 2);
    }

    #[test]
    fn install_is_offered_only_for_a_missing_server_with_an_installer() {
        let missing = ServerStatus::Missing("not found".into());
        let state = |status, installer| install_state(status, "", false, None, installer);
        assert_eq!(state(&missing, true), Some(InstallState::Install));
        assert_eq!(state(&missing, false), None);
        assert_eq!(state(&ServerStatus::Ready, true), None);
    }
}
