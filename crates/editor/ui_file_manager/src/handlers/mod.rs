use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::*;
use gpui::*;
use std::path::{Path, PathBuf};
use ui::notification::Notification;
use ui::ContextModal as _;
use ui_common::in_task::InTask as _;

use crate::components::FileManagerDrawer;
use crate::utils::fs_metadata::{self, FsMetadataManager};
use crate::utils::git_integration;
use crate::utils::open_tabs;
use crate::utils::{actions::*, tree::FolderNode, types::*};

/// Give `metadata` the folder colours of the project at `root`: the
/// preloaded ones, else read in a task.
pub(crate) fn load_folder_colors(
    metadata: &mut FsMetadataManager,
    root: &Path,
    cx: &mut Context<FileManagerDrawer>,
) {
    metadata.begin_load(root);
    if let Some(loaded) = crate::preload::take_preloaded_metadata(root) {
        metadata.finish_load(root, loaded);
        return;
    }
    let root = root.to_path_buf();
    let read_from = root.clone();
    cx.in_task(
        TaskDescription::new("Read folder colours", "file-manager", TaskDuration::Short),
        move |_| fs_metadata::read(&read_from),
        move |drawer, loaded, cx| {
            drawer.fs_metadata.finish_load(&root, loaded);
            cx.notify();
        },
    )
    .detach();
}

pub fn handle_folder_select(
    d: &mut FileManagerDrawer,
    path: PathBuf,
    cx: &mut Context<FileManagerDrawer>,
) {
    d.selected_folder = Some(path.clone());
    d.selected_items.clear();
    d.selection_anchor = None;
    if let Some(ref mut t) = d.folder_tree {
        t.toggle_expanded(&path);
    }
    cx.notify();
}

pub fn handle_item_click(
    d: &mut FileManagerDrawer,
    item: &FileItem,
    mods: &Modifiers,
    cx: &mut Context<FileManagerDrawer>,
) {
    let additive = mods.control || mods.platform;

    if mods.shift {
        // Shift-click: extend the selection to a contiguous range between the
        // anchor and the clicked item, following the on-screen (filtered/sorted)
        // order. Without Ctrl held this replaces the selection; with Ctrl it
        // adds the range. The anchor itself is left unchanged.
        let items = d.get_filtered_items();
        let anchor = d
            .selection_anchor
            .clone()
            .unwrap_or_else(|| item.path.clone());
        let anchor_idx = items.iter().position(|i| i.path == anchor);
        let click_idx = items.iter().position(|i| i.path == item.path);

        if let (Some(a), Some(c)) = (anchor_idx, click_idx) {
            if !additive {
                d.selected_items.clear();
            }
            let (lo, hi) = if a <= c { (a, c) } else { (c, a) };
            for it in &items[lo..=hi] {
                if d.picker_entry(it).is_none_or(|entry| entry.selectable) {
                    d.selected_items.insert(it.path.clone());
                }
            }
        } else {
            // Anchor no longer visible (e.g. filtered out): fall back to single-select.
            d.selected_items.clear();
            d.selected_items.insert(item.path.clone());
            d.selection_anchor = Some(item.path.clone());
        }
    } else if additive {
        // Ctrl/Cmd-click: toggle this item and make it the new anchor.
        if d.selected_items.contains(&item.path) {
            d.selected_items.remove(&item.path);
        } else {
            d.selected_items.insert(item.path.clone());
        }
        d.selection_anchor = Some(item.path.clone());
    } else {
        // Plain click: single-select and set the anchor.
        d.selected_items.clear();
        d.selected_items.insert(item.path.clone());
        d.selection_anchor = Some(item.path.clone());
    }
    cx.notify();
}

/// Select every item currently visible in the active folder (Ctrl/Cmd+A).
pub fn handle_select_all(d: &mut FileManagerDrawer, cx: &mut Context<FileManagerDrawer>) {
    let items = d.get_filtered_items();
    // Where a picker is open, only what it may return.
    let may = |item: &&FileItem| d.picker_entry(item).is_none_or(|entry| entry.selectable);
    let paths: Vec<PathBuf> = items.iter().filter(may).map(|i| i.path.clone()).collect();
    d.selection_anchor = paths.first().cloned();
    d.selected_items = paths.into_iter().collect();
    cx.notify();
}

pub fn handle_item_double_click(
    d: &mut FileManagerDrawer,
    item: &FileItem,
    cx: &mut Context<FileManagerDrawer>,
) {
    if item.is_folder {
        d.selected_folder = Some(item.path.clone());
    } else {
        cx.emit(FileSelected {
            path: item.path.clone(),
            file_type_def: item.file_type_def.clone(),
        });
    }
    cx.notify();
}

pub fn handle_open_item(
    d: &mut FileManagerDrawer,
    action: &OpenItem,
    cx: &mut Context<FileManagerDrawer>,
) {
    let path = Path::new(&action.item_path);
    let items = d.get_filtered_items();
    if let Some(item) = items.iter().find(|item| item.path == path) {
        handle_item_double_click(d, item, cx);
    }
}

pub fn handle_create_asset(
    d: &mut FileManagerDrawer,
    action: &CreateAsset,
    cx: &mut Context<FileManagerDrawer>,
) {
    let ft = d
        .registered_file_types
        .iter()
        .find(|x| x.id.as_str() == action.file_type_id)
        .cloned();
    let has_creation_directory = ft
        .as_ref()
        .is_some_and(|file_type| file_type.creation_directory.is_some());
    let folder = match ft.as_ref() {
        Some(file_type) => {
            match file_type.creation_folder(d.project_path.as_deref(), d.selected_folder.as_deref())
            {
                Ok(folder) => folder,
                Err(error) => {
                    tracing::error!("create_asset: {error}");
                    return;
                }
            }
        }
        None => match d.selected_folder.clone() {
            Some(folder) => folder,
            None => return,
        },
    };
    // The file is made on the writer thread, which cannot ask the open tabs:
    // which of the names it may try they hold is asked here.
    let held = match ft.as_ref() {
        Some(def) => open_tabs::open_among(
            (0..NAMES_ASKED_OF_TABS).map(|number| def.asset_path(&folder, None, number)),
            cx,
        ),
        None => open_tabs::open_among(
            (0..NAMES_ASKED_OF_TABS).map(|number| unregistered_path(&folder, action, number)),
            cx,
        ),
    };
    let action = action.clone();
    let into = folder.clone();
    // Behind any copy into the folder, which could be taking the same name.
    let paths = vec![folder.clone()];
    let created = editor_task_queue::writes::write_to(paths, "Create asset", move || {
        if let Some(def) = ft {
            // The same creation the agent's `create_file_of_type` tool runs.
            return def
                .create_asset(&into, None, |path| held.contains(path))
                .map(|_| ());
        }
        let mut number = 0;
        let mut path = unregistered_path(&into, &action, number);
        while engine_fs::virtual_fs::exists(&path).unwrap_or(false) || held.contains(&path) {
            number += 1;
            path = unregistered_path(&into, &action, number);
        }
        let content = if action.default_content.is_null() {
            vec![]
        } else {
            action.default_content.to_string().into_bytes()
        };
        engine_fs::virtual_fs::save_file(&path, &content).map_err(|error| error.to_string())
    });
    cx.spawn(async move |drawer, cx| {
        match created.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::error!("create_asset: {error}");
                return;
            }
            // The write panicked; its task log says why.
            Err(_) => return,
        }
        let _ = drawer.update(cx, |drawer, cx| {
            if has_creation_directory {
                drawer.selected_folder = Some(folder);
            }
            drawer.refresh_folder_tree(cx);
            drawer.mark_directory_cache_dirty();
            cx.notify();
        });
    })
    .detach();
}

/// How many of a new asset's candidate names the open tabs are asked about.
const NAMES_ASKED_OF_TABS: usize = 256;

/// The `number`th path tried for a new file of a type no plugin registered.
fn unregistered_path(folder: &Path, action: &CreateAsset, number: usize) -> PathBuf {
    let stem = format!("New{}", action.display_name.replace(' ', ""));
    let extension = &action.extension;
    let name = match number {
        0 => format!("{stem}.{extension}"),
        number => format!("{stem}_{number}.{extension}"),
    };
    crate::utils::cloud_join(folder, &name)
}

pub fn handle_new_file(
    d: &mut FileManagerDrawer,
    action: &NewFile,
    w: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    if !action.folder_path.is_empty() {
        d.selected_folder = Some(PathBuf::from(&action.folder_path));
    }
    d.start_new_file(w, cx);
}

pub fn handle_new_folder(
    d: &mut FileManagerDrawer,
    action: &NewFolder,
    w: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    let base = if !action.folder_path.is_empty() {
        Some(PathBuf::from(&action.folder_path))
    } else {
        d.selected_folder.clone()
    };
    let Some(folder) = base else {
        return;
    };
    let mut c = 1;
    let mut name = "New Folder".to_string();
    let mut fp = crate::utils::cloud_join(&folder, &name);
    while open_tabs::is_taken(&fp, cx) {
        name = format!("New Folder ({})", c);
        fp = crate::utils::cloud_join(&folder, &name);
        c += 1;
    }
    d.selected_folder = Some(folder);
    if let Err(e) = engine_fs::virtual_fs::create_dir_all(&fp) {
        tracing::error!("new_folder: {}", e);
    } else {
        crate::utils::start_rename(d, fp, w, cx);
        d.mark_directory_cache_dirty();
    }
}

pub fn handle_delete_item(
    d: &mut FileManagerDrawer,
    w: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    let items: Vec<PathBuf> = d.selected_items.iter().cloned().collect();
    d.delete_asking(items, w, cx);
}

pub fn handle_rename_item(
    d: &mut FileManagerDrawer,
    w: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    if let Some(item) = d.selected_items.iter().next().cloned() {
        crate::utils::start_rename(d, item, w, cx);
    }
}

pub fn handle_duplicate_item(d: &mut FileManagerDrawer, cx: &mut Context<FileManagerDrawer>) {
    let mut copies = Vec::new();
    for item in d.selected_items.iter().cloned().collect::<Vec<PathBuf>>() {
        if let (Some(parent), Some(name)) = (item.parent(), item.file_name()) {
            let ns = name.to_string_lossy();
            let mut c = 1;
            let mut nn = format!("{}_copy", ns);
            let mut np = crate::utils::cloud_join(parent, &nn);
            while d.name_taken(&np, cx) {
                nn = format!("{}_copy_{}", ns, c);
                np = crate::utils::cloud_join(parent, &nn);
                c += 1;
            }
            d.copying.insert(np.clone());
            copies.push((item.clone(), np));
        }
    }
    let window = cx.active_window();
    d.start_copies(copies, window, cx, |_, _, _| {});
    cx.notify();
}

/// Copy a read-only class folder into the project as a new, editable class:
/// the folder's contents come along, but the copy is given a fresh class id
/// (the class-id rule), leaving the plugin's original untouched.
pub fn handle_copy_class_to_project(
    d: &mut FileManagerDrawer,
    a: &CopyClassToProject,
    cx: &mut Context<FileManagerDrawer>,
) {
    let Some(project_root) = d.project_path.clone() else {
        tracing::warn!("copy class to project: no project is open");
        return;
    };
    let src = if a.item_path.is_empty() {
        d.selected_items.iter().next().cloned()
    } else {
        Some(PathBuf::from(&a.item_path))
    };
    let Some(src) = src else {
        tracing::warn!("copy class to project: no class is selected");
        return;
    };
    match pulsar_class::copy_class_dir(&src, &project_root) {
        Ok(dest) => tracing::info!(
            "Copied the class {} into the project at {}",
            src.display(),
            dest.display()
        ),
        Err(error) => tracing::error!("copy class to project: {error}"),
    }
    d.refresh_folder_tree(cx);
    d.mark_directory_cache_dirty();
    cx.notify();
}

pub fn handle_copy(d: &mut FileManagerDrawer, _cx: &mut Context<FileManagerDrawer>) {
    d.clipboard = Some((d.selected_items.iter().cloned().collect(), false));
}

pub fn handle_cut(d: &mut FileManagerDrawer, _cx: &mut Context<FileManagerDrawer>) {
    d.clipboard = Some((d.selected_items.iter().cloned().collect(), true));
}

pub fn handle_paste(d: &mut FileManagerDrawer, cx: &mut Context<FileManagerDrawer>) {
    let Some(target) = d.selected_folder.clone() else {
        return;
    };
    d.paste_updating(&target, cx);
}

pub fn handle_open_in_file_manager(
    d: &mut FileManagerDrawer,
    _a: &OpenInFileManager,
    _cx: &mut Context<FileManagerDrawer>,
) {
    let p = d
        .selected_folder
        .clone()
        .or_else(|| d.selected_items.iter().next().cloned());
    if let Some(path) = p {
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("explorer")
                .arg(path.to_string_lossy().to_string())
                .spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .arg(path.to_string_lossy().to_string())
                .spawn();
        }
        #[cfg(target_os = "linux")]
        {
            let _ = std::process::Command::new("xdg-open")
                .arg(path.to_string_lossy().to_string())
                .spawn();
        }
    }
}

pub fn handle_open_terminal_here(
    d: &mut FileManagerDrawer,
    _a: &OpenTerminalHere,
    _cx: &mut Context<FileManagerDrawer>,
) {
    let f = d.selected_folder.clone().or_else(|| {
        d.selected_items.iter().next().and_then(|p| {
            if engine_fs::virtual_fs::is_dir(p) {
                Some(p.clone())
            } else {
                p.parent().map(|x| x.to_path_buf())
            }
        })
    });
    if let Some(folder) = f {
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("cmd")
                .args(["/c", "start", "cmd"])
                .current_dir(folder)
                .spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open")
                .args(["-a", "Terminal"])
                .arg(folder.to_string_lossy().to_string())
                .spawn();
        }
        #[cfg(target_os = "linux")]
        {
            for t in &["gnome-terminal", "konsole", "xterm"] {
                if std::process::Command::new(t)
                    .current_dir(&folder)
                    .spawn()
                    .is_ok()
                {
                    break;
                }
            }
        }
    }
}

pub fn handle_validate_asset(
    _: &mut FileManagerDrawer,
    _: &ValidateAsset,
    _: &mut Context<FileManagerDrawer>,
) {
    tracing::info!("validate not impl");
}
pub fn handle_toggle_favorite(
    _: &mut FileManagerDrawer,
    _: &ToggleFavorite,
    _: &mut Context<FileManagerDrawer>,
) {
    tracing::info!("favorite not impl");
}
pub fn handle_toggle_hidden(
    drawer: &mut FileManagerDrawer,
    _: &ToggleHidden,
    cx: &mut Context<FileManagerDrawer>,
) {
    drawer.show_hidden_files = !drawer.show_hidden_files;
    drawer.persist_preference(
        "show_hidden_files",
        engine_state::ConfigValue::Bool(drawer.show_hidden_files),
    );
    drawer.directory_cache_dirty = true;
    cx.notify();
}
pub fn handle_show_history(
    _: &mut FileManagerDrawer,
    _: &ShowHistory,
    _: &mut Context<FileManagerDrawer>,
) {
    tracing::info!("history not impl");
}
pub fn handle_check_multiuser_sync(
    _: &mut FileManagerDrawer,
    _: &CheckMultiuserSync,
    _: &mut Context<FileManagerDrawer>,
) {
    tracing::info!("multiuser not impl");
}

/// `content`, the text of a `.gitignore`, with the line `entry` taken out if
/// it was there and added if it was not.
fn toggled_gitignore(content: &str, entry: &str) -> String {
    if content.lines().any(|line| line.trim() == entry) {
        content
            .lines()
            .filter(|line| line.trim() != entry)
            .collect::<Vec<_>>()
            .join("\n")
    } else if content.is_empty() {
        entry.to_string()
    } else {
        format!("{}\n{}", content.trim_end(), entry)
    }
}

pub fn handle_toggle_gitignore(
    d: &mut FileManagerDrawer,
    _: &ToggleGitignore,
    cx: &mut Context<FileManagerDrawer>,
) {
    let Some(item) = d.selected_items.iter().next() else {
        return;
    };
    let Some(proj) = &d.project_path else {
        return;
    };
    let Ok(rel) = item.strip_prefix(proj) else {
        return;
    };
    let entry = rel.to_string_lossy().replace('\\', "/");
    let gitignore = proj.join(".gitignore");
    ui_common::close_hooks::wait_for_writes_on_quit(cx);
    let window = cx.active_window();
    // Read and written in one job, so two toggles in a row both count.
    let paths = vec![gitignore.clone()];
    let done = editor_task_queue::writes::write_to(paths, "Update .gitignore", move || {
        let content = match engine_fs::virtual_fs::read_to_string(&gitignore) {
            Ok(content) => content,
            // One that is there and cannot be read must not be replaced.
            Err(error) if engine_fs::virtual_fs::exists(&gitignore).unwrap_or(true) => {
                return Err(error);
            }
            Err(_) => String::new(),
        };
        let toggled = toggled_gitignore(&content, &entry);
        engine_fs::virtual_fs::save_file(&gitignore, toggled.as_bytes())
    });
    cx.spawn(async move |drawer, cx| {
        let Ok(result) = done.await else {
            return;
        };
        let _ = drawer.update(cx, |_, cx| {
            if let Err(error) = result {
                show_error(
                    window,
                    format!("Could not update .gitignore: {error:#}"),
                    cx,
                );
            }
            cx.notify();
        });
    })
    .detach();
}

/// Log `message` and show it in `window`.
fn show_error(window: Option<AnyWindowHandle>, message: String, cx: &mut App) {
    tracing::error!("{message}");
    if let Some(window) = window {
        let _ = window.update(cx, |_, window, cx| {
            window.push_notification(Notification::error(message), cx);
        });
    }
}

pub fn handle_set_color_override(
    d: &mut FileManagerDrawer,
    action: &SetColorOverride,
    cx: &mut Context<FileManagerDrawer>,
) {
    let p = if action.item_path.is_empty() {
        d.selected_items.iter().next().cloned()
    } else {
        Some(PathBuf::from(&action.item_path))
    };
    if let Some(path) = p {
        let color = action.color.as_ref().map(|c| {
            let hex = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
            gpui::rgb(hex).into()
        });
        if let Err(e) = d.fs_metadata.set_color_override(&path, color) {
            tracing::error!("set_color: {}", e);
        } else {
            cx.notify();
        }
    }
}

pub fn handle_toggle_deleted_files(d: &mut FileManagerDrawer, cx: &mut Context<FileManagerDrawer>) {
    d.show_deleted_files = !d.show_deleted_files;
    if d.show_deleted_files {
        load_deleted_files(d, cx);
    }
    cx.notify();
}

pub fn handle_select_deleted_commit(
    d: &mut FileManagerDrawer,
    action: &SelectDeletedCommit,
    cx: &mut Context<FileManagerDrawer>,
) {
    d.selected_deleted_commit = Some(action.commit.clone());
    load_deleted_files(d, cx);
    cx.notify();
}

/// Ask git, off the UI thread, for the recent commits and what the selected
/// one deleted. A later ask replaces this one, so an older answer never lands
/// on a newer one.
fn load_deleted_files(d: &mut FileManagerDrawer, cx: &mut Context<FileManagerDrawer>) {
    let Some(proj) = d.project_path.clone() else {
        return;
    };
    let commit = d
        .selected_deleted_commit
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());
    let read = cx.background_executor().spawn(async move {
        (
            git_integration::recent_commits(&proj, 30),
            git_integration::deleted_files_in_commit(&proj, &commit),
        )
    });
    d.deleted_files_load = Some(cx.spawn(async move |drawer, cx| {
        let (commits, deleted) = read.await;
        let _ = drawer.update(cx, |drawer, cx| {
            drawer.recent_commits = commits.clone();
            drawer
                .commit_picker
                .update(cx, |picker, _cx| picker.set_commits(commits));
            drawer.deleted_files = deleted.into();
            cx.notify();
        });
    }));
}

pub fn handle_restore_file(
    d: &mut FileManagerDrawer,
    action: &RestoreFile,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    let proj = match d.project_path.clone() {
        Some(p) => p,
        None => return,
    };

    let restore_path = PathBuf::from(&action.item_path);
    let commit = if action.commit.is_empty() {
        d.selected_deleted_commit
            .clone()
            .unwrap_or_else(|| "HEAD".to_string())
    } else {
        action.commit.clone()
    };

    ui_common::close_hooks::wait_for_writes_on_quit(cx);
    let window = window.window_handle();
    let full_path = proj.join(&restore_path);
    let restored = restore_path.clone();
    // git reads the history and the file can be large: with the copies.
    let done =
        editor_task_queue::writes::copy(vec![full_path.clone()], "Restore file", move || {
            let content = git_integration::read_file_from_commit(&proj, &commit, &restored)
                .map_err(|error| format!("not read from commit {commit}: {error}"))?;
            if let Some(parent) = full_path.parent() {
                engine_fs::virtual_fs::create_dir_all(parent)
                    .map_err(|error| format!("{error:#}"))?;
            }
            engine_fs::virtual_fs::save_file(&full_path, &content)
                .map_err(|error| format!("{error:#}"))
        });
    cx.spawn(async move |drawer, cx| {
        let Ok(result) = done.await else {
            return;
        };
        let _ = drawer.update(cx, |drawer, cx| match result {
            Ok(()) => {
                tracing::info!("Restored {}", restore_path.display());
                let left = drawer.deleted_files.iter();
                let left = left.filter(|entry| entry.path != restore_path);
                drawer.deleted_files = left.cloned().collect();
                drawer.files_changed(cx);
            }
            Err(error) => show_error(
                Some(window),
                format!("Could not restore {}: {error}", restore_path.display()),
                cx,
            ),
        });
    })
    .detach();
}

impl FileManagerDrawer {
    pub fn set_project_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.project_path = Some(path.clone());
        self.mount_problems = engine_fs::virtual_fs::mount_problems(&path);
        self.refresh_folder_tree(cx);
        self.selected_folder = Some(path.clone());
        load_folder_colors(&mut self.fs_metadata, &path, cx);
        crate::utils::references::read_ahead(path);
        self.mark_directory_cache_dirty();
        cx.notify();
    }

    /// The project's folder tree, kept current as files change on disk.
    pub fn folder_tree(&self) -> Option<&FolderNode> {
        self.folder_tree.as_ref()
    }

    /// Create an asset of the registered file type `file_type_id`, as the
    /// folder menu's New does. Returns false when no such type is registered.
    pub fn create_asset_of_type(&mut self, file_type_id: &str, cx: &mut Context<Self>) -> bool {
        if !self
            .registered_file_types
            .iter()
            .any(|file_type| file_type.id.as_str() == file_type_id)
        {
            return false;
        }
        let action = CreateAsset {
            file_type_id: file_type_id.to_string(),
            display_name: String::new(),
            extension: String::new(),
            default_content: serde_json::Value::Null,
        };
        handle_create_asset(self, &action, cx);
        true
    }

    /// The folder whose contents are listed.
    pub fn selected_folder(&self) -> Option<&std::path::Path> {
        self.selected_folder.as_deref()
    }

    /// List `path`'s contents, clearing the selection. Unlike clicking a folder
    /// in the drawer's own tree, this leaves the tree's expansion alone.
    pub fn show_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.selected_folder.as_deref() != Some(path.as_path()) {
            self.selected_items.clear();
            self.selection_anchor = None;
        }
        self.selected_folder = Some(path);
        cx.notify();
    }

    /// Whether the folder tree beside the folder's contents is hidden.
    pub fn folder_tree_hidden(&self) -> bool {
        self.folder_tree_hidden
    }

    /// Hide or show the folder tree beside the folder's contents.
    pub fn set_folder_tree_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if self.folder_tree_hidden != hidden {
            self.folder_tree_hidden = hidden;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_gitignore_entry_is_added_once_and_taken_out_again() {
        let added = toggled_gitignore("target\n", "Maps/Old");
        assert_eq!(added, "target\nMaps/Old");
        assert_eq!(toggled_gitignore(&added, "Maps/Old"), "target");
        assert_eq!(toggled_gitignore("", "a.txt"), "a.txt");
    }
}
