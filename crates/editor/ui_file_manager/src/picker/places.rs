//! Read-only shortcuts for both file-picker scopes.

use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
};
use ui_common::tokens;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::picker::Scope;
use engine_state::{ConfigValue, GlobalSettings};
use gpui::{prelude::*, *};
use pulsar_settings::editor::file_manager::{NS, OWNER, PICKER_BOOKMARKS};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
};

use crate::FileManagerDrawer;

const MAX_BOOKMARKS: usize = 64;
const MAX_RECENT: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Bookmarks,
    System,
    Volumes,
    Recent,
}

#[derive(Default)]
pub(super) struct Sidebar {
    collapsed: HashSet<Section>,
    pub(super) locations: Locations,
}

#[derive(Default)]
pub(super) struct Locations {
    system: Vec<(&'static str, PathBuf)>,
    volumes: Vec<PathBuf>,
}

/// Resolve shortcuts on the picker's listing worker.
pub(super) fn locations(scope: &Scope) -> Locations {
    if let Scope::Sandboxed(root) = scope {
        return Locations {
            system: vec![("Project Root", root.clone())],
            volumes: Vec::new(),
        };
    }

    let system = [
        ("Home", dirs::home_dir()),
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Pictures", dirs::picture_dir()),
        ("Music", dirs::audio_dir()),
        ("Videos", dirs::video_dir()),
    ]
    .into_iter()
    .filter_map(|(name, path)| Some((name, path?)))
    .collect();
    Locations {
        system,
        volumes: volumes(),
    }
}

#[cfg(windows)]
fn volumes() -> Vec<PathBuf> {
    // SAFETY: GetLogicalDrives takes no arguments and only returns a bit per
    // drive letter.
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    (b'A'..=b'Z')
        .filter(|letter| mask & (1 << (letter - b'A')) != 0)
        .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
        .collect()
}

#[cfg(not(windows))]
fn volumes() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

#[derive(Default)]
struct RecentFolders(Vec<PathBuf>);
impl Global for RecentFolders {}

pub(super) fn record_recent(folder: PathBuf, cx: &mut App) {
    if !cx.has_global::<RecentFolders>() {
        cx.set_global(RecentFolders::default());
    }
    RecentFolders::update_global(cx, |recent, _| {
        recent.0.retain(|path| path != &folder);
        recent.0.insert(0, folder);
        recent.0.truncate(MAX_RECENT);
    });
}

fn bookmarks() -> Vec<PathBuf> {
    let Ok(ConfigValue::Array(values)) =
        engine_state::settings::global_config().get(NS, OWNER, PICKER_BOOKMARKS)
    else {
        return Vec::new();
    };
    values
        .into_iter()
        .filter_map(|value| value.as_str().ok().map(PathBuf::from))
        .take(MAX_BOOKMARKS)
        .collect()
}

fn update_bookmark(path: &Path, add: bool, cx: &mut Context<FileManagerDrawer>) {
    static SAVE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let Some(path_text) = path.to_str() else {
        return;
    };
    let mut folders = bookmarks();
    if add {
        if folders.len() >= MAX_BOOKMARKS || folders.iter().any(|folder| folder == path) {
            return;
        }
        folders.push(PathBuf::from(path_text));
    } else {
        folders.retain(|folder| folder != path);
    }

    let Some(handle) = engine_state::settings::global_config().owner_handle(NS, OWNER) else {
        return;
    };
    let value = ConfigValue::Array(
        folders
            .into_iter()
            .map(|folder| ConfigValue::String(folder.to_string_lossy().into_owned()))
            .collect(),
    );
    if let Err(error) = handle.set(PICKER_BOOKMARKS, value) {
        tracing::warn!(%error, "Could not update picker bookmarks");
        return;
    }

    editor_task_queue::global().submit(
        TaskDescription::new("Save picker bookmarks", "file manager", TaskDuration::Short),
        |task| {
            task.set_phase("Saving file manager preferences");
            let _save = SAVE.lock();
            GlobalSettings::new()
                .save_owner_keys(OWNER, &[PICKER_BOOKMARKS])
                .map_err(|error| error.to_string())
        },
    );
    cx.refresh_windows();
    cx.notify();
}

fn visible_in_scope(path: &Path, scope: &Scope) -> bool {
    match scope {
        Scope::Sandboxed(root) => path.strip_prefix(root).is_ok_and(|relative| {
            relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        }),
        Scope::Unsandboxed => path.is_absolute() && !engine_fs::is_cloud_path(path),
    }
}

pub(crate) fn render(
    drawer: &FileManagerDrawer,
    cx: &mut Context<FileManagerDrawer>,
) -> impl IntoElement {
    let picker = drawer
        .picker
        .as_ref()
        .expect("shortcut sidebar requires picker mode");
    let local = matches!(&picker.options.scope, Scope::Unsandboxed);
    let bookmarks = bookmarks();
    let recent = cx
        .try_global::<RecentFolders>()
        .map(|folders| folders.0.clone())
        .unwrap_or_default();
    let bookmark = drawer.selected_folder.clone().filter(|path| {
        !picker.busy
            && path.to_str().is_some()
            && bookmarks.len() < MAX_BOOKMARKS
            && !bookmarks.contains(path)
    });
    let theme = cx.theme();

    v_flex()
        .id("picker-places")
        .size_full()
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.border)
        .overflow_y_scroll()
        .p_2()
        .gap_2()
        .child(section(Section::Bookmarks, "Bookmarks", drawer, cx, |cx| {
            v_flex()
                .children(
                    bookmarks
                        .into_iter()
                        .filter(|path| visible_in_scope(path, &picker.options.scope))
                        .map(|path| place(drawer, &path, None, IconName::Bookmark, true, cx)),
                )
                .child(
                    Button::new("add-bookmark")
                        .label("Add Bookmark")
                        .icon(IconName::Plus)
                        .small()
                        .ghost()
                        .disabled(bookmark.is_none())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(path) = &bookmark {
                                update_bookmark(path, true, cx);
                            }
                        })),
                )
        }))
        .child(section(
            Section::System,
            if local { "System" } else { "Project" },
            drawer,
            cx,
            |cx| {
                v_flex().children(picker.places.locations.system.iter().map(|(label, path)| {
                    place(
                        drawer,
                        path,
                        Some(label),
                        if *label == "Home" {
                            IconName::Home
                        } else {
                            IconName::Folder
                        },
                        false,
                        cx,
                    )
                }))
            },
        ))
        .when(local, |sidebar| {
            sidebar.child(section(Section::Volumes, "Volumes", drawer, cx, |cx| {
                v_flex().children(
                    picker
                        .places
                        .locations
                        .volumes
                        .iter()
                        .map(|path| place(drawer, path, None, IconName::HardDrive, false, cx)),
                )
            }))
        })
        .child(section(Section::Recent, "Recent", drawer, cx, |cx| {
            let recent: Vec<_> = recent
                .into_iter()
                .filter(|path| visible_in_scope(path, &picker.options.scope))
                .collect();
            v_flex()
                .when(recent.is_empty(), |body| {
                    body.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("No recent folders"),
                    )
                })
                .children(
                    recent
                        .iter()
                        .map(|path| place(drawer, path, None, IconName::Clock, false, cx)),
                )
        }))
}

fn section(
    section: Section,
    title: &'static str,
    drawer: &FileManagerDrawer,
    cx: &mut Context<FileManagerDrawer>,
    body: impl FnOnce(&mut Context<FileManagerDrawer>) -> Div,
) -> impl IntoElement {
    let expanded = drawer
        .picker
        .as_ref()
        .is_some_and(|picker| !picker.places.collapsed.contains(&section));
    v_flex()
        .id(title)
        .flex_shrink_0()
        .border_b_1()
        .border_color(cx.theme().border.opacity(0.6))
        .pb_1()
        .child(
            h_flex()
                .id("section-toggle")
                .gap_2()
                .h_7()
                .px_2()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().muted_foreground)
                .hover(|style| style.bg(cx.theme().secondary.opacity(0.5)))
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(tokens::ICON_ROW),
                )
                .child(title)
                .on_click(cx.listener(move |drawer, _, _, cx| {
                    if let Some(picker) = &mut drawer.picker {
                        if !picker.places.collapsed.remove(&section) {
                            picker.places.collapsed.insert(section);
                        }
                        cx.notify();
                    }
                })),
        )
        .when(expanded, |container| container.child(body(cx)))
}

fn place(
    drawer: &FileManagerDrawer,
    path: &Path,
    label: Option<&str>,
    icon: IconName,
    bookmark: bool,
    cx: &mut Context<FileManagerDrawer>,
) -> impl IntoElement {
    let selected = drawer.selected_folder.as_deref() == Some(path);
    let label = label.map(ToOwned::to_owned).unwrap_or_else(|| {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    });
    let target = path.to_owned();
    let full_path = path.to_string_lossy().into_owned();
    let busy = drawer.picker.as_ref().is_some_and(|picker| picker.busy);
    h_flex()
        .id(SharedString::from(format!("{label}:{full_path}")))
        .min_w_0()
        .gap_1()
        .rounded_md()
        .when(selected, |row| row.bg(cx.theme().accent.opacity(0.18)))
        .child(
            Button::new("navigate")
                .icon(icon)
                .label(label)
                .tooltip(full_path)
                .small()
                .ghost()
                .flex_1()
                .min_w_0()
                .justify_start()
                .disabled(busy)
                .on_click(cx.listener(move |drawer, _, window, cx| {
                    drawer.navigate_picker(Some(target.clone()), window, cx);
                })),
        )
        .when(bookmark, |row| {
            let path = path.to_owned();
            row.child(
                Button::new("remove")
                    .icon(IconName::Close)
                    .tooltip("Remove bookmark")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        update_bookmark(&path, false, cx);
                    })),
            )
        })
}
