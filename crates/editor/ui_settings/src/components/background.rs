use engine_state::ConfigValue;
use gpui::{div, prelude::*, px, AnyElement, Context, SharedString};
use ui::{button::Button, v_flex, ActiveTheme as _, Sizable as _};

use super::{fields::commit, SettingsScreen};
use crate::utils::model::SettingId;

pub(super) fn background_image_button(
    element_id: SharedString,
    id: SettingId,
    current: &ConfigValue,
    target: ui_common::code_background::Target,
    cx: &mut Context<SettingsScreen>,
) -> AnyElement {
    use std::path::PathBuf;
    use ui_common::file_picker::{pick, Options, Scope, Selection};

    let path = PathBuf::from(current.as_str().unwrap_or_default());
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Choose Image…".to_owned());
    let error = ui_common::code_background::error(target, cx).map(ToOwned::to_owned);
    let button = Button::new(element_id)
        .label(label)
        .outline()
        .small()
        .max_w(px(260.0))
        .on_click(cx.listener(move |_, _, _, cx| {
            let mut options = Options::new(
                Scope::Unsandboxed,
                Selection::files(ui_common::code_background::EXTENSIONS.iter().copied()),
            );
            options.start_directory = path.parent().map(ToOwned::to_owned);
            let title = match target {
                ui_common::code_background::Target::Code => "Choose Code Editor Background",
                ui_common::code_background::Target::Blueprint => {
                    "Choose Blueprint Editor Background"
                }
            };
            let picked = pick(title, options, cx);
            let id = id.clone();
            cx.spawn(async move |screen, cx| {
                let Some(path) = picked.await.and_then(|paths| paths.into_iter().next()) else {
                    return;
                };
                let _ = screen.update(cx, |screen, cx| {
                    commit(
                        screen,
                        &id,
                        ConfigValue::String(path.to_string_lossy().into_owned()),
                        false,
                        cx,
                    );
                });
            })
            .detach();
        }))
        .into_any_element();
    v_flex()
        .gap_1()
        .max_w(px(260.0))
        .child(button)
        .when_some(error, |row, error| {
            row.child(div().text_xs().text_color(cx.theme().danger).child(error))
        })
        .into_any_element()
}
