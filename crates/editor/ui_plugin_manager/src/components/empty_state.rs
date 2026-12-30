use gpui::*;
use ui::IconName;
use ui_common::chrome;

pub fn render_empty_state(
    cx: &mut Context<crate::screen::PluginManagerWindow>,
) -> impl IntoElement {
    chrome::empty_state(
        IconName::Puzzle,
        "Nothing selected",
        "Select an extension to see what it contributes and the contracts it provides and requires.",
        cx,
    )
}
