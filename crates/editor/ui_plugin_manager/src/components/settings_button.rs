//! The Settings button on a plugin's page: it opens the plugin's own page in
//! the settings, and asks which one when it has a page in both windows.

use gpui::*;
use ui::{button::Button, popup_menu::PopupMenuExt as _, IconName, Sizable as _};
use ui_common::menu::{OpenEditorSettingsPage, OpenProjectSettingsPage};
use ui_settings::{plugin_page_title, WindowKind};

use crate::model::Entry;

/// The button, or nothing for an entry without settings.
pub(super) fn render(entry: &Entry) -> Option<AnyElement> {
    let editor = plugin_page_title(WindowKind::Editor, &entry.id);
    let project = plugin_page_title(WindowKind::Project, &entry.id);
    let button = Button::new("plugin-settings")
        .small()
        .icon(IconName::Settings)
        .label("Settings");
    Some(match (editor, project) {
        (None, None) => return None,
        (Some(page), None) => button
            .on_click(move |_, _, cx| {
                cx.dispatch_action(&OpenEditorSettingsPage { page: page.clone() });
            })
            .into_any_element(),
        (None, Some(page)) => button
            .on_click(move |_, _, cx| {
                cx.dispatch_action(&OpenProjectSettingsPage { page: page.clone() });
            })
            .into_any_element(),
        (Some(editor), Some(project)) => button
            .popup_menu(move |menu, _, _| {
                menu.menu(
                    "Editor Settings",
                    Box::new(OpenEditorSettingsPage {
                        page: editor.clone(),
                    }),
                )
                .menu(
                    "Project Settings",
                    Box::new(OpenProjectSettingsPage {
                        page: project.clone(),
                    }),
                )
            })
            .into_any_element(),
    })
}
