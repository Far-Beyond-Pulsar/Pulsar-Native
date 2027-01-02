//! The Settings button on a plugin's page: it opens the plugin's own page in
//! the settings window, asking which one when it has pages in both.

use std::path::PathBuf;

use gpui::{AnyElement, App, Corner, IntoElement, SharedString};
use rust_i18n::t;
use ui::{button::Button, menu::PopupMenuItem, IconName, Sizable as _};
use ui_settings::{plugin_page_title, WindowKind};

use crate::model::Entry;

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

/// The Settings button for `entry`, or `None` when it has no settings.
pub(crate) fn render(entry: &Entry, settings: &SettingsAction) -> Option<AnyElement> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn action(editor: Option<&str>, project: Option<&str>) -> SettingsAction {
        SettingsAction::of(editor.map(str::to_owned), project.map(str::to_owned))
    }

    #[test]
    fn a_plugin_without_settings_gets_no_button() {
        assert_eq!(action(None, None), SettingsAction::None);
        assert!(action(None, None).menu().is_empty());
    }

    #[test]
    fn a_plugin_with_only_editor_settings_gets_one_button() {
        let action = action(Some("JSON"), None);
        assert_eq!(
            action,
            SettingsAction::Open(SettingsWindow::Editor, "JSON".into())
        );
        assert!(action.menu().is_empty());
    }

    #[test]
    fn a_plugin_with_only_project_settings_gets_one_button() {
        let action = action(None, Some("JSON"));
        assert_eq!(
            action,
            SettingsAction::Open(SettingsWindow::Project, "JSON".into())
        );
        assert!(action.menu().is_empty());
    }

    #[test]
    fn a_plugin_with_both_settings_gets_a_menu_editor_first() {
        let action = action(Some("JSON"), Some("JSON"));
        assert_eq!(
            action,
            SettingsAction::Choose {
                editor: "JSON".into(),
                project: "JSON".into(),
            }
        );
        assert_eq!(
            action.menu(),
            [
                (SettingsWindow::Editor, "JSON"),
                (SettingsWindow::Project, "JSON")
            ]
        );
    }
}
