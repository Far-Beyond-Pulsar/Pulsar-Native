//! Widgets shared by the Git Manager views.

use crate::{
    CopyFullPath, CopyRelativePath, DiscardFileChanges, IgnoreExtension, IgnoreFile, IgnoreFolder,
    ListState, OpenInExplorer, models::*,
};
use gpui::*;
use jiff::Timestamp;
use rust_i18n::t;
use std::sync::Arc;
use ui::{ActiveTheme as _, IconName, h_flex, menu::popup_menu::PopupMenu, scroll::Scrollbar};
use ui_common::chrome;

/// A windowed list with its scrollbar, filling the space it is given. Rows
/// have one fixed height, so nothing is measured or allocated per row: the
/// list only asks for the rows in view (the same way the nav sidebar does).
pub(crate) fn virtual_panel(list: UniformList, state: &ListState) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(list.track_scroll(&state.scroll).size_full())
        .child(
            div()
                .absolute()
                .inset_0()
                .child(Scrollbar::vertical(&state.bar, &state.scroll)),
        )
}

pub(crate) fn status_color(status: ChangeStatus, cx: &App) -> Hsla {
    let theme = cx.theme();
    match status {
        ChangeStatus::Added | ChangeStatus::Untracked => theme.success,
        ChangeStatus::Deleted => theme.danger,
        ChangeStatus::Renamed | ChangeStatus::Copied => theme.info,
        ChangeStatus::Modified => theme.warning,
    }
}

/// Colour of a graph lane; neighbouring lane ids get well separated hues.
pub(crate) fn lane_color(index: usize) -> Hsla {
    const HUES: [f32; 8] = [0.58, 0.08, 0.38, 0.83, 0.14, 0.50, 0.97, 0.70];
    hsla(HUES[index % HUES.len()], 0.68, 0.58, 1.0)
}

/// Deterministic hue from author name for the initials avatar.
fn author_hue(name: &str) -> f32 {
    let hash: u32 = name
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_add((b as u32).wrapping_mul(31)));
    (hash % 360) as f32 / 360.0
}

fn author_initials(name: &str) -> String {
    let mut parts = name.split_whitespace().filter(|s| !s.is_empty());
    let first = parts
        .next()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let last = parts
        .next_back()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    format!("{}{}", first, last)
}

/// A round avatar: the GitHub image when it has loaded, initials otherwise.
pub(crate) fn avatar(
    image: Option<Arc<gpui::RenderImage>>,
    author: &str,
    diameter: f32,
) -> AnyElement {
    match image {
        Some(image) => img(gpui::ImageSource::Render(image))
            .w(px(diameter))
            .h(px(diameter))
            .rounded_full()
            .flex_shrink_0()
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element(),
        None => h_flex()
            .w(px(diameter))
            .h(px(diameter))
            .rounded_full()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .bg(hsla(author_hue(author), 0.55, 0.45, 1.0))
            .text_size(px((diameter * 0.36).max(8.0)))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(white())
            .child(author_initials(author))
            .into_any_element(),
    }
}

/// "3 hours ago", "Mar 4", "Mar 4, 2023".
pub(crate) fn relative_time(time: Timestamp) -> String {
    let now = Timestamp::now();
    let seconds = now.duration_since(time).as_secs();
    if seconds < 0 {
        return t!("Time.JustNow").to_string();
    }
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    match () {
        _ if seconds < 45 => t!("Time.JustNow").to_string(),
        _ if minutes < 60 => format!("{}m ago", minutes.max(1)),
        _ if hours < 24 => format!("{}h ago", hours),
        _ if days < 7 => format!("{}d ago", days),
        _ if time.strftime("%Y").to_string() == now.strftime("%Y").to_string() => {
            time.strftime("%b %-d").to_string()
        }
        _ => time.strftime("%b %-d, %Y").to_string(),
    }
}

/// A small rounded label.
pub(crate) fn pill(text: impl Into<SharedString>, color: Hsla, filled: bool) -> Div {
    let base = div()
        .px_1p5()
        .py_0p5()
        .rounded(px(4.))
        .flex_shrink_0()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into());
    if filled {
        base.bg(color.opacity(0.9)).text_color(white())
    } else {
        base.bg(color.opacity(0.14))
            .border_1()
            .border_color(color.opacity(0.4))
            .text_color(color)
    }
}

/// Centered icon + message.
pub(crate) fn placeholder(icon: IconName, message: impl Into<SharedString>, cx: &App) -> Div {
    chrome::empty_state(icon, message, "", cx)
}

/// The file context menu of a working-tree file.
pub(crate) fn file_menu(
    path: String,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, window, cx| {
        let fp = path.clone();
        let ext = std::path::Path::new(&fp)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string();
        let folders: Vec<String> = {
            let norm = fp.replace('\\', "/");
            let mut parts: Vec<&str> = norm.split('/').collect();
            parts.pop();
            let mut folders = Vec::new();
            while !parts.is_empty() {
                folders.push(parts.join("/"));
                parts.pop();
            }
            folders
        };

        let menu = menu
            .menu(
                t!("Menu.DiscardChanges"),
                Box::new(DiscardFileChanges { path: fp.clone() }),
            )
            .separator()
            .menu(
                t!("Menu.IgnoreFile"),
                Box::new(IgnoreFile { path: fp.clone() }),
            );
        let menu = if folders.is_empty() {
            menu
        } else {
            menu.submenu(
                t!("Menu.IgnoreFolder"),
                window,
                cx,
                move |mut sub, _w, _c| {
                    for folder in &folders {
                        sub = sub.menu(
                            SharedString::from(folder.clone()),
                            Box::new(IgnoreFolder {
                                folder: folder.clone(),
                            }),
                        );
                    }
                    sub
                },
            )
        };
        let menu = if ext.is_empty() {
            menu
        } else {
            menu.menu(
                SharedString::from(format!("Ignore *.{}", ext)),
                Box::new(IgnoreExtension { path: fp.clone() }),
            )
        };
        menu.separator()
            .menu(
                t!("Menu.CopyRelativePath"),
                Box::new(CopyRelativePath { path: fp.clone() }),
            )
            .menu(
                t!("Menu.CopyFullPath"),
                Box::new(CopyFullPath { path: fp.clone() }),
            )
            .separator()
            .menu(
                t!("Menu.ShowInExplorer"),
                Box::new(OpenInExplorer { path: fp }),
            )
    }
}

/// Copy-only menu for files of a commit.
pub(crate) fn commit_file_menu(
    path: String,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _window, _cx| {
        menu.menu(
            t!("Menu.CopyRelativePath"),
            Box::new(CopyRelativePath { path: path.clone() }),
        )
        .menu(
            t!("Menu.CopyFullPath"),
            Box::new(CopyFullPath { path: path.clone() }),
        )
    }
}
