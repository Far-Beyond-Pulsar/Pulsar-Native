//! Path-based file operations, for the drawer's own handlers and for other
//! views of the project's files (the editor's left sidebar).
//!
//! The drawer's handlers act on its selection; these take the paths, so a view
//! with its own selection can use the same operations and the same clipboard.

use std::path::{Path, PathBuf};

use gpui::{AnyWindowHandle, App, Context};
use ui::notification::Notification;
use ui::ContextModal as _;
use ui_common::file_tabs;

use crate::components::FileManagerDrawer;
use crate::utils::tree::FolderNode;
use crate::utils::types::FileItem;
use crate::utils::{cloud_join, open_tabs};

/// Characters a file name cannot contain.
const INVALID_NAME_CHARS: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

fn remote(path: &Path) -> bool {
    engine_fs::virtual_fs::is_remote() || engine_fs::is_cloud_path(path)
}

fn exists(path: &Path) -> bool {
    engine_fs::virtual_fs::exists(path).unwrap_or(false)
}

/// Copy the file or folder `from` to `to`, which must not exist yet: it may
/// have appeared since its name was picked. Blocks.
fn copy_new(from: &Path, to: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(!exists(to), "{} already exists", to.display());
    if let Some(folder) = to.parent() {
        engine_fs::virtual_fs::create_dir_all(folder)?;
    }
    if remote(from) || remote(to) {
        let data = engine_fs::virtual_fs::read_file(from)?;
        engine_fs::virtual_fs::write_file(to, &data)
    } else {
        crate::utils::operations::copy_local(from, to)
    }
}

/// Whether moving `from` into `folder` means copying: they are on different
/// drives (or mounts), so a rename cannot do it.
#[cfg(unix)]
pub(crate) fn crosses_volumes(from: &Path, folder: &Path) -> bool {
    use engine_fs::providers::device;
    // A move that is a copy deletes the original: between local drives only.
    if remote(from) || remote(folder) {
        return false;
    }
    match (device(from), device(folder)) {
        (Some(from), Some(folder)) => from != folder,
        _ => false,
    }
}

/// Whether moving `from` into `folder` means copying: they are on different
/// drives, so a rename cannot do it.
#[cfg(not(unix))]
pub(crate) fn crosses_volumes(from: &Path, folder: &Path) -> bool {
    // A move that is a copy deletes the original: between local drives only.
    if remote(from) || remote(folder) {
        return false;
    }
    let drive = |path: &Path| match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => Some(prefix.as_os_str().to_ascii_lowercase()),
        _ => None,
    };
    drive(from) != drive(folder)
}

/// Fails unless every file in `from` is in `to` at the same size. A file can
/// arrive or grow while a folder is being copied (a download, an unpacking
/// archive), and deleting the original would lose it.
fn copied_whole(from: &Path, to: &Path) -> anyhow::Result<()> {
    if engine_fs::virtual_fs::is_dir(from) {
        for entry in engine_fs::virtual_fs::list_dir_whole(from)? {
            copied_whole(&from.join(&entry.name), &to.join(&entry.name))?;
        }
        return Ok(());
    }
    let size = |path: &Path| engine_fs::virtual_fs::metadata(path).map(|found| found.size);
    anyhow::ensure!(
        size(to).is_ok_and(|copied| size(from).is_ok_and(|whole| copied == whole)),
        "{} changed while it was copied",
        from.display()
    );
    Ok(())
}

/// Whether `a` and `b` are one local file: on a case-insensitive filesystem
/// `Readme.md` renamed to `README.md` finds "itself" at the new name.
fn same_file(a: &Path, b: &Path) -> bool {
    if remote(a) || remote(b) {
        return false;
    }
    match (
        engine_fs::virtual_fs::canonicalize(a),
        engine_fs::virtual_fs::canonicalize(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Why nothing may be given the name `name`.
pub(crate) fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("A name is required".into());
    }
    if name.contains(INVALID_NAME_CHARS) {
        return Err("Invalid file name".into());
    }
    Ok(())
}

/// Why `old` may not become `new`: something else is there.
pub(crate) fn check_free(old: &Path, new: &Path) -> Result<(), String> {
    if exists(new) && !same_file(old, new) {
        let name = new.file_name().unwrap_or_default().to_string_lossy();
        return Err(format!("{name} already exists"));
    }
    Ok(())
}

/// `name` in `folder`, or `<stem> copy[ n].<ext>` there when `name` is taken.
pub fn free_name_in(folder: &Path, name: &str) -> PathBuf {
    free_name_where(folder, name, exists)
}

/// [`free_name_in`], with `taken` saying which paths are not free.
pub(crate) fn free_name_where(
    folder: &Path,
    name: &str,
    mut taken: impl FnMut(&Path) -> bool,
) -> PathBuf {
    let first = cloud_join(folder, name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    (1..)
        .map(|n| {
            let copy = if n == 1 {
                format!("{stem} copy")
            } else {
                format!("{stem} copy {n}")
            };
            let candidate = match ext {
                Some(ext) => format!("{copy}.{ext}"),
                None => copy,
            };
            cloud_join(folder, &candidate)
        })
        .find(|path| !taken(path))
        .expect("some copy name is free")
}

impl FileManagerDrawer {
    /// The files directly in `folder`, by name: not its subfolders, nor hidden
    /// files. A folder-based asset counts as a file.
    ///
    /// Never reads the folder here: this is what a view's `render` calls. It
    /// returns the listing last read (empty before the first read), and notes
    /// a missing or outdated one for [`Self::load_tree_listings`].
    pub fn tree_listing(&self, folder: &Path) -> std::rc::Rc<Vec<FileItem>> {
        self.tree_files.get(folder)
    }

    /// Whether a listing [`Self::tree_listing`] was asked for is still to come.
    pub fn tree_listings_pending(&self) -> bool {
        self.tree_files.pending()
    }

    /// Read, in a task, the folders [`Self::tree_listing`] could not answer.
    /// When a listing differs from what it returned, `content_revision`
    /// changes and the drawer notifies.
    pub fn load_tree_listings(&mut self, cx: &mut Context<Self>) {
        use ui_common::in_task::InTask as _;
        let Some(folders) = self.tree_files.start_load() else {
            return;
        };
        let reader = self.folder_reader();
        let generation = self.tree_files.generation();
        let task = cx.in_task(
            editor_task_queue::TaskDescription::new(
                "Read content tree folders",
                "file manager",
                editor_task_queue::TaskDuration::Short,
            ),
            move |ctx| {
                ctx.set_phase("Reading the folders from the file index");
                let hidden = crate::utils::state::HiddenFiles::current();
                folders
                    .into_iter()
                    .map(|folder| {
                        let mut items: Vec<FileItem> = reader
                            .read_items_for_folder(&folder)
                            .into_iter()
                            .filter(|item| !item.is_folder && !hidden.contains(&item.name, false))
                            .collect();
                        items.sort_by_cached_key(|item| item.name.to_lowercase());
                        (folder, items)
                    })
                    .collect::<Vec<_>>()
            },
            move |drawer, listings, cx| {
                if drawer.tree_files.finish_load(generation, listings) {
                    drawer.content_revision = drawer.content_revision.wrapping_add(1);
                    cx.notify();
                }
                // Asked for while this ran.
                drawer.load_tree_listings(cx);
            },
        );
        self.tree_files.loading(task);
    }

    /// Changes whenever the folder tree or a cached listing is replaced.
    pub fn content_revision(&self) -> u64 {
        self.content_revision
    }

    /// Replace the folder tree, which invalidates views built from it.
    pub(crate) fn set_folder_tree(&mut self, tree: Option<FolderNode>) {
        self.folder_tree = tree;
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// List the folder holding `path` with `path` selected and scrolled into
    /// view.
    pub fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(folder) = path.parent() else {
            return;
        };
        self.show_folder(folder.to_path_buf(), cx);
        self.selected_items.clear();
        self.selected_items.insert(path.clone());
        self.selection_anchor = Some(path.clone());
        self.pending_reveal = Some(path);
        cx.notify();
    }

    /// Whether `path` is among the items selected in the folder's contents.
    pub fn is_item_selected(&self, path: &Path) -> bool {
        self.selected_items.contains(path)
    }

    /// Whether there is something to paste.
    pub fn has_clipboard(&self) -> bool {
        self.clipboard
            .as_ref()
            .is_some_and(|(items, _)| !items.is_empty())
    }

    /// Put `paths` on the drawer's clipboard, to move (`cut`) or copy them on
    /// the next paste here or in the drawer.
    pub fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        self.clipboard = Some((paths, cut));
    }

    /// Whether nothing may be called `path`: [`open_tabs::is_taken`], or a
    /// copy that is still running will put its file there.
    pub(crate) fn name_taken(&self, path: &Path, cx: &mut App) -> bool {
        self.copying.contains(path) || open_tabs::is_taken(path, cx)
    }

    /// Copy each `(from, to)` in the background: a paste, duplicate or import
    /// can be gigabytes. Copies run one at a time, in the order asked, on
    /// their own thread so saves do not wait for them, and quitting waits for
    /// them. Failures are shown in `window`; `then` gets the copies that
    /// worked.
    pub(crate) fn start_copies(
        &mut self,
        copies: Vec<(PathBuf, PathBuf)>,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<(PathBuf, PathBuf)>, &mut Context<Self>) + 'static,
    ) {
        self.start_transfers(copies, false, window, cx, then);
    }

    /// Move each `(from, to)` that no rename can, as [`Self::start_copies`]
    /// copies: the original is removed once its copy is whole. `then` gets
    /// those that worked.
    pub(crate) fn start_moves(
        &mut self,
        moves: Vec<(PathBuf, PathBuf)>,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<(PathBuf, PathBuf)>, &mut Context<Self>) + 'static,
    ) {
        self.start_transfers(moves, true, window, cx, then);
    }

    fn start_transfers(
        &mut self,
        copies: Vec<(PathBuf, PathBuf)>,
        remove_originals: bool,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<(PathBuf, PathBuf)>, &mut Context<Self>) + 'static,
    ) {
        if copies.is_empty() {
            return;
        }
        // A class copied within the project must not keep its class id: the
        // next scan would give one of the two a new one, maybe the original.
        let project = (!remove_originals)
            .then(|| self.project_path.clone())
            .flatten();
        let targets: Vec<PathBuf> = copies.iter().map(|(_, to)| to.clone()).collect();
        self.copying.extend(targets.iter().cloned());
        let touched = copies
            .iter()
            .flat_map(|(from, to)| [from.clone(), to.clone()])
            .collect();
        let done = editor_task_queue::writes::copy(touched, "Copy project files", move || {
            copies
                .into_iter()
                .map(|(from, to)| {
                    let objects = level_files::objects_beside(&from);
                    let mut result = match &objects {
                        Some(objects) => copy_new(objects, &level_files::objects_folder(&to)),
                        None => Ok(()),
                    };
                    result = result.and_then(|()| copy_new(&from, &to));
                    let in_project = project.as_ref().is_some_and(|root| from.starts_with(root));
                    if result.is_ok() && in_project && pulsar_class::registry::is_class_dir(&to) {
                        result = pulsar_class::id::assign_fresh_class_id(&to)
                            .map(|_| ())
                            .map_err(anyhow::Error::msg);
                    }
                    if remove_originals && result.is_ok() {
                        let whole = copied_whole(&from, &to).and_then(|()| match &objects {
                            Some(objects) => {
                                copied_whole(objects, &level_files::objects_folder(&to))
                            }
                            None => Ok(()),
                        });
                        result = whole
                            .and_then(|()| engine_fs::virtual_fs::delete_path(&from))
                            .and_then(|()| match &objects {
                                Some(objects) => engine_fs::virtual_fs::delete_path(objects),
                                None => Ok(()),
                            })
                            .map_err(|error| {
                                anyhow::anyhow!("copied, but the original stays: {error:#}")
                            });
                    }
                    (from, to, result)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |drawer, cx| {
            // Cancelled only when the copy panicked; its task says why.
            let results = done.await.unwrap_or_default();
            let _ = drawer.update(cx, |drawer, cx| {
                for target in &targets {
                    drawer.copying.remove(target);
                }
                let mut copied = Vec::new();
                for (from, to, result) in results {
                    match result {
                        Ok(()) => copied.push((from, to)),
                        Err(error) => {
                            tracing::error!(?from, ?to, "copy: {error:#}");
                            let message = format!("Could not copy to {}: {error:#}", to.display());
                            if let Some(window) = window {
                                let _ = window.update(cx, |_, window, cx| {
                                    window.push_notification(Notification::error(message), cx);
                                });
                            }
                        }
                    }
                }
                drawer.files_changed(cx);
                then(drawer, copied, cx);
            });
        })
        .detach();
    }

    /// Paste the clipboard into `folder`. A name already taken there gets a
    /// "copy" suffix, so nothing is overwritten; a cut item already in
    /// `folder` stays put. Returns where the items went, or are going: copies
    /// are made in the background.
    ///
    /// What names a cut item keeps its old path: [`Self::paste_updating`] does not.
    pub fn paste_into(&mut self, folder: &Path, cx: &mut Context<Self>) -> Vec<PathBuf> {
        self.paste(folder, &mut Vec::new(), cx)
    }

    /// [`Self::paste_into`], which also gives the files that name a cut item its new path.
    pub fn paste_updating(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let cut = match &self.clipboard {
            Some((items, true)) => items.clone(),
            _ => {
                self.paste_into(folder, cx);
                return;
            }
        };
        let planned = cut.into_iter().filter_map(|item| {
            let to = cloud_join(folder, item.file_name()?.to_str()?);
            (to != item).then_some((item, to))
        });
        let folder = folder.to_path_buf();
        self.move_updating(planned.collect(), cx, move |drawer, cx| {
            let mut moved = Vec::new();
            drawer.paste(&folder, &mut moved, cx);
            moved
        });
    }

    /// [`Self::paste_into`]. What it moved is added to `moved`, from where and to where.
    fn paste(
        &mut self,
        folder: &Path,
        moved: &mut Vec<(PathBuf, PathBuf)>,
        cx: &mut Context<Self>,
    ) -> Vec<PathBuf> {
        let Some((items, is_cut)) = self.clipboard.clone() else {
            return Vec::new();
        };
        let (mut pasted, mut refused) = (Vec::new(), Vec::new());
        let mut copies = Vec::new();
        for item in &items {
            let Some(name) = item.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if is_cut && item.parent() == Some(folder) {
                pasted.push(item.clone());
                continue;
            }
            if folder.starts_with(item) {
                tracing::error!(?item, ?folder, "paste: cannot paste a folder into itself");
                continue;
            }
            if let Some(reason) = is_cut
                .then(|| file_tabs::rename_refused(item, cx))
                .flatten()
            {
                file_tabs::say_refused(reason, cx);
                refused.push(item.clone());
                continue;
            }
            let target = free_name_where(folder, &name, |path| self.name_taken(path, cx));
            if !is_cut {
                // Reserved now, so the next item does not pick it too.
                self.copying.insert(target.clone());
                copies.push((item.clone(), target.clone()));
                pasted.push(target);
                continue;
            }
            // Through the virtual filesystem, or announced like its operations,
            // so the project's file index lists the result at once.
            match level_files::rename(item, &target) {
                Ok(()) => {
                    open_tabs::renamed(item, &target, cx);
                    moved.push((item.clone(), target.clone()));
                    pasted.push(target);
                }
                Err(error) => tracing::error!("paste: {}", error),
            }
        }
        let window = cx.active_window();
        self.start_copies(copies, window, cx, |_, _, _| {});
        if is_cut {
            // What is refused now can be pasted once its tab is closed.
            self.clipboard = (!refused.is_empty()).then_some((refused, true));
        }
        self.files_changed(cx);
        pasted
    }

    /// Rename `old` to `new_name` in the same folder, carrying its colour and
    /// other metadata. Refuses an invalid name or one already taken.
    ///
    /// What names `old` keeps the old path: [`Self::rename_updating`] does not.
    pub fn rename_path(
        &mut self,
        old: &Path,
        new_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<PathBuf, String> {
        if self.may_rename(old, new_name, cx)? == old {
            return Ok(old.to_path_buf());
        }
        let new_name = new_name.trim();
        let new = self
            .operations
            .rename_item(old, new_name)
            .map_err(|error| error.to_string())?;
        if let Err(error) = self.fs_metadata.rename_file(old, &new) {
            tracing::error!("rename_file: {}", error);
        }
        open_tabs::renamed(old, &new, cx);
        if let Some(selected) = &self.selected_folder {
            if let Ok(rest) = selected.strip_prefix(old) {
                self.selected_folder = Some(new.join(rest));
            }
        }
        if self.selected_items.remove(old) {
            self.selected_items.insert(new.clone());
        }
        self.files_changed(cx);
        Ok(new)
    }

    /// The path `old` gets when it is renamed to `new_name`, or why it may not be.
    pub(crate) fn may_rename(
        &self,
        old: &Path,
        new_name: &str,
        cx: &mut App,
    ) -> Result<PathBuf, String> {
        let new_name = new_name.trim();
        check_name(new_name)?;
        if old.file_name().and_then(|n| n.to_str()) == Some(new_name) {
            return Ok(old.to_path_buf());
        }
        let parent = old.parent().ok_or("No parent directory")?;
        let new = cloud_join(parent, new_name);
        check_free(old, &new)?;
        if let Some(reason) = open_tabs::rename_refused(old, &new, cx) {
            file_tabs::say_refused(reason.clone(), cx);
            return Err(reason);
        }
        Ok(new)
    }

    /// Re-read the tree and listings after this drawer changed files.
    pub(crate) fn files_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh_folder_tree(cx);
        self.mark_directory_cache_dirty();
        cx.notify();
    }

    /// Rebuild the project's folder tree off the UI thread, as a task.
    ///
    /// Walking the project is never done on the UI thread: it reads the file
    /// index, which a busy watcher (a build, a checkout) can hold for a long
    /// time. Requests while a rebuild runs collapse into one more rebuild
    /// after it, so a burst of file events costs at most two walks, and the
    /// tree shown is never older than the last request.
    pub(crate) fn refresh_folder_tree(&mut self, cx: &mut Context<Self>) {
        if self.folder_tree_refresh.is_some() {
            self.folder_tree_stale = true;
            return;
        }
        let Some(root) = self.project_path.clone() else {
            return;
        };
        self.folder_tree_stale = false;
        let (tx, rx) = smol::channel::bounded(1);
        let walk_root = root.clone();
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                format!("Read folder tree: {}", root.display()),
                "fs",
                editor_task_queue::TaskDuration::Short,
            ),
            move |ctx| {
                ctx.set_phase("Walking the project's folders");
                let _ = tx.send_blocking(FolderNode::from_path(&walk_root));
                Ok(())
            },
        );
        self.folder_tree_refresh = Some(cx.spawn(async move |drawer, cx| {
            let tree = rx.recv().await.ok();
            let _ = drawer.update(cx, |drawer, cx| {
                drawer.folder_tree_refresh = None;
                // A tree read for a project this drawer no longer shows is
                // dropped; the rebuild below reads the current one.
                match tree {
                    Some(tree) if drawer.project_path.as_ref() == Some(&root) => {
                        drawer.set_folder_tree(tree);
                        cx.notify();
                    }
                    Some(_) => drawer.folder_tree_stale = true,
                    // The task failed; its log in the Tasks window says why.
                    None => {}
                }
                if std::mem::take(&mut drawer.folder_tree_stale) {
                    drawer.refresh_folder_tree(cx);
                }
            });
        }));
    }

    /// The index of the item a [`Self::reveal`] asked to scroll to, among
    /// `items`, taking the request.
    pub(crate) fn take_pending_reveal(&mut self, items: &[FileItem]) -> Option<usize> {
        let path = self.pending_reveal.as_ref()?;
        let index = items.iter().position(|item| &item.path == path)?;
        self.pending_reveal = None;
        Some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_another_drive_makes_a_move_a_copy() {
        let into = |from: &str| crosses_volumes(Path::new(from), Path::new("C:/project/Maps"));
        assert!(into("D:/textures/rock.png"));
        assert!(!into("c:/downloads/rock.png"));
    }

    #[test]
    fn an_original_with_more_than_was_copied_is_not_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("a.txt"), "one").unwrap();
        copy_new(&from, &to).unwrap();
        assert!(copied_whole(&from, &to).is_ok());
        std::fs::write(from.join("a.txt"), "one and more").unwrap();
        assert!(copied_whole(&from, &to).is_err());
        std::fs::write(from.join("a.txt"), "one").unwrap();
        std::fs::write(from.join("late.txt"), "").unwrap();
        assert!(copied_whole(&from, &to).is_err());
    }

    #[test]
    fn a_taken_name_gets_a_copy_suffix_before_its_extension() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        assert_eq!(
            free_name_in(folder, "Hero.class"),
            folder.join("Hero.class")
        );
        std::fs::write(folder.join("Hero.class"), "").unwrap();
        assert_eq!(
            free_name_in(folder, "Hero.class"),
            folder.join("Hero copy.class")
        );
        std::fs::write(folder.join("Hero copy.class"), "").unwrap();
        assert_eq!(
            free_name_in(folder, "Hero.class"),
            folder.join("Hero copy 2.class")
        );
        std::fs::create_dir(folder.join("Maps")).unwrap();
        assert_eq!(free_name_in(folder, "Maps"), folder.join("Maps copy"));
        std::fs::write(folder.join(".env"), "").unwrap();
        assert_eq!(free_name_in(folder, ".env"), folder.join(".env copy"));
    }
}
