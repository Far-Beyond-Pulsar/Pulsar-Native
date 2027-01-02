use gpui::prelude::FluentBuilder;
use gpui::*;
use rust_i18n::t;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, StyledExt};
use ui_common::tokens;

use crate::model::{first_sentence, Entry, EntryKind, PackageState};

/// One row of the list: icon, name, what the plugin does, and a mark when its
/// state matters.
pub fn render_plugin_item(
    entry: &Entry,
    selected: bool,
    cx: &mut Context<crate::screen::PluginManagerWindow>,
) -> impl IntoElement {
    let open_id = entry.id.clone();
    let description = pulsar_plugins::translated(&entry.description);
    let sentence = match first_sentence(&description) {
        "" => "No description".to_string(),
        sentence => sentence.to_string(),
    };

    h_flex()
        .id(SharedString::from(format!("plugin-{}", entry.id)))
        .w_full()
        .h(px(68.))
        .px_2()
        .gap_2()
        .items_center()
        .justify_start()
        .rounded_md()
        .border_1()
        .border_color(if selected {
            cx.theme().border
        } else {
            cx.theme().transparent
        })
        .bg(if selected {
            cx.theme().secondary.opacity(0.55)
        } else {
            cx.theme().transparent
        })
        .when(!entry.enabled, |row| row.opacity(0.6))
        .cursor_pointer()
        .hover(|style| style.bg(cx.theme().secondary.opacity(0.4)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select(Some(open_id.clone()), cx);
        }))
        .child(render_plugin_icon(entry, 44.0, cx))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .text_sm()
                        .font_semibold()
                        .text_color(cx.theme().foreground)
                        .child(pulsar_plugins::translated(&entry.name)),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(sentence),
                ),
        )
        .children(render_mark(entry, cx))
}

/// The mark of a state that matters: needs attention, an update, or off.
fn render_mark(
    entry: &Entry,
    cx: &mut Context<crate::screen::PluginManagerWindow>,
) -> Option<AnyElement> {
    if entry.needs_attention() {
        return Some(
            Icon::new(IconName::TriangleAlert)
                .size(tokens::ICON_ROW)
                .flex_shrink_0()
                .text_color(cx.theme().warning)
                .into_any_element(),
        );
    }
    let update = entry
        .package
        .as_ref()
        .is_some_and(|row| matches!(row.state, PackageState::Update(_)));
    let text = if update {
        t!("Packages.Button.Confirm.Update").into_owned()
    } else if !entry.enabled {
        "Off".to_string()
    } else {
        return None;
    };
    Some(
        div()
            .flex_shrink_0()
            .px_1p5()
            .py_px()
            .rounded_sm()
            .bg(cx.theme().secondary.opacity(0.55))
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .into_any_element(),
    )
}

/// The images plugins registered, decoded once each (keyed by the bytes'
/// address: a `PluginIcon`'s bytes are `'static`).
fn icon_image(icon: &'static pulsar_plugins::PluginIcon) -> std::sync::Arc<Image> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static IMAGES: OnceLock<Mutex<HashMap<usize, Arc<Image>>>> = OnceLock::new();
    let format = ui_common::image_format(icon.format);
    let mut images = IMAGES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    images
        .entry(icon.bytes.as_ptr() as usize)
        .or_insert_with(|| Arc::new(Image::from_bytes(format, icon.bytes.to_vec())))
        .clone()
}

/// An entry's icon in a `size` px square: the image its plugin registered
/// (`pulsar_plugins::PluginIcon`), else a glyph for its kind.
pub fn render_plugin_icon(
    entry: &Entry,
    size: f32,
    cx: &mut Context<crate::screen::PluginManagerWindow>,
) -> impl IntoElement {
    let frame = div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_lg()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center();
    match pulsar_plugins::icon_of(&entry.id) {
        Some(icon) => frame
            .child(
                img(icon_image(icon))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element(),
        None => frame
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().secondary.opacity(0.5))
            .child(
                Icon::new(match entry.kind {
                    EntryKind::Engine => IconName::Cpu,
                    EntryKind::Library | EntryKind::Package => IconName::Box,
                    _ => IconName::Puzzle,
                })
                .size(px(size * 0.5))
                .text_color(cx.theme().muted_foreground),
            )
            .into_any_element(),
    }
}
