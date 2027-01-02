//! Deleting from the drawer moves items to the project's trash, so a delete
//! can be taken back: from its notification, or with Ctrl+Z.
//!
//! Each delete gets its own timestamped folder under [`TRASH_DIR`], holding
//! the items at their project-relative paths, as a convert-in-place import
//! does with the sources it replaces. The trash is the user's: nothing trims
//! it. Deleting an item that is already in it removes that item for good.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use asset_import::TRASH_DIR;
use engine_fs::virtual_fs;
use gpui::{Context, InteractiveElement as _, Window};
use rust_i18n::t;
use ui::button::Button;
use ui::notification::Notification;
use ui::ContextModal as _;

use crate::components::FileManagerDrawer;
use crate::utils::history::DrawerEdit;
use crate::utils::{cloud_join, free_name_in, open_tabs};

/// How long the notification of a delete offers to undo it.
const UNDO_OFFER: Duration = Duration::from_secs(10);

/// What could not be done, by path, and why.
pub(crate) type Failures = Vec<(PathBuf, String)>;

/// One item a delete moved.
struct Item {
    /// Where it is in the project, or was before the delete.
    path: PathBuf,
    /// Its place in the trash.
    slot: PathBuf,
    in_trash: bool,
}

/// One delete: everything it moved to the trash.
pub(crate) struct Deletion {
    /// The delete's own folder in the trash, which also identifies it.
    folder: PathBuf,
    items: Vec<Item>,
}

impl Deletion {
    /// Move `paths` to the trash of the project at `root`. An item inside
    /// another of `paths` goes with it. Returns nothing to undo when no item
    /// could be moved.
    pub(crate) fn apply(root: &Path, paths: &[PathBuf]) -> (Option<Self>, Failures) {
        let folder = new_folder(root);
        let mut items = Vec::new();
        let mut failures = Failures::new();
        // The objects of a split level go with it.
        let with_level: Vec<PathBuf> = paths
            .iter()
            .filter_map(|path| level_files::objects_beside(path))
            .collect();
        for path in outermost(paths) {
            if with_level.iter().any(|objects| path.starts_with(objects)) {
                continue;
            }
            let moved = slot(&folder, root, path).and_then(|slot| {
                move_item(path, &slot)?;
                Ok(slot)
            });
            match moved {
                Ok(slot) => items.push(Item {
                    path: path.to_path_buf(),
                    slot,
                    in_trash: true,
                }),
                Err(error) => failures.push((path.to_path_buf(), format!("{error:#}"))),
            }
        }
        let deletion = (!items.is_empty()).then_some(Self { folder, items });
        (deletion, failures)
    }

    /// Put the items back where they were. One whose name has been taken
    /// since comes back as a copy beside it. An item that cannot be moved
    /// stays in the trash. Returns where the items are now.
    pub(crate) fn restore(&mut self) -> (Vec<PathBuf>, Failures) {
        let mut restored = Vec::new();
        let mut failures = Failures::new();
        for item in self.items.iter_mut().filter(|item| item.in_trash) {
            let (Some(folder), Some(name)) = (item.path.parent(), item.path.file_name()) else {
                continue;
            };
            let target = free_name_in(folder, &name.to_string_lossy());
            match move_item(&item.slot, &target) {
                Ok(()) => {
                    item.in_trash = false;
                    item.path = target.clone();
                    restored.push(target);
                }
                Err(error) => failures.push((item.path.clone(), format!("{error:#}"))),
            }
        }
        (restored, failures)
    }

    /// Delete what [`Self::restore`] put back again. Returns where the items
    /// it moved to the trash were.
    pub(crate) fn reapply(&mut self) -> (Vec<PathBuf>, Failures) {
        let mut deleted = Vec::new();
        let mut failures = Failures::new();
        for item in self.items.iter_mut().filter(|item| !item.in_trash) {
            match move_item(&item.path, &item.slot) {
                Ok(()) => {
                    item.in_trash = true;
                    deleted.push(item.path.clone());
                }
                Err(error) => failures.push((item.path.clone(), format!("{error:#}"))),
            }
        }
        (deleted, failures)
    }

    /// The delete's own folder in the trash.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where the items it moved to the trash were.
    pub(crate) fn deleted(&self) -> Vec<PathBuf> {
        let gone = self.items.iter().filter(|item| item.in_trash);
        gone.map(|item| item.path.clone()).collect()
    }

    /// Whether everything it deleted has been put back.
    pub(crate) fn is_restored(&self) -> bool {
        self.items.iter().all(|item| !item.in_trash)
    }
}

/// Where `path` goes inside `folder`: its project-relative path, or its name
/// when it is outside the project.
fn slot(folder: &Path, root: &Path, path: &Path) -> anyhow::Result<PathBuf> {
    let inside = match path.strip_prefix(root) {
        Ok(inside) => inside.to_string_lossy(),
        Err(_) => path.file_name().unwrap_or_default().to_string_lossy(),
    };
    anyhow::ensure!(!inside.is_empty(), "it is the project's own folder");
    Ok(cloud_join(folder, &inside))
}

fn move_item(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(parent) = to.parent() {
        virtual_fs::create_dir_all(parent)?;
    }
    level_files::rename(from, to)
}

/// A folder in the trash no other delete uses.
fn new_folder(root: &Path) -> PathBuf {
    let trash = cloud_join(root, TRASH_DIR);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    (now..)
        .map(|stamp| cloud_join(&trash, &stamp.to_string()))
        .find(|folder| !virtual_fs::exists(folder).unwrap_or(false))
        .expect("some moment is free")
}

/// `paths` without those inside another of them.
fn outermost(paths: &[PathBuf]) -> impl Iterator<Item = &Path> {
    paths.iter().map(PathBuf::as_path).filter(|path| {
        !paths
            .iter()
            .any(|other| other != path && path.starts_with(other))
    })
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

impl FileManagerDrawer {
    /// Delete `paths`: they move to the project's trash, and a notification
    /// offers to undo it. Those already in the trash are removed for good.
    pub fn delete_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project_path.clone() else {
            return;
        };
        let trash = cloud_join(&root, TRASH_DIR);
        let (gone, kept): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .iter()
            .cloned()
            .partition(|path| path.starts_with(&trash));

        self.remove_for_good(
            outermost(&gone).map(Path::to_path_buf).collect(),
            window,
            cx,
        );
        // Renames into the trash, so they happen here: the tabs of what moved
        // close before anything can save to the old path.
        let (deletion, failures) = Deletion::apply(&root, &kept);
        let moved = deletion.iter().flat_map(|deletion| &deletion.items);
        let deleted: Vec<PathBuf> = moved.map(|item| item.path.clone()).collect();
        open_tabs::deleted(&deleted, cx);

        for path in paths {
            self.selected_items.remove(path);
        }
        if let Some(deletion) = deletion {
            self.offer_undo(&deletion, window, cx);
            self.history.push(DrawerEdit::Delete(deletion));
            self.history.seal();
        }
        report_deletes(&failures, window, cx);
        self.files_changed(cx);
    }

    /// Delete `paths`, which are in the trash already. A folder can hold
    /// gigabytes, so it goes with the copies.
    fn remove_for_good(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        ui_common::close_hooks::wait_for_writes_on_quit(cx);
        let gone = paths.clone();
        let done = editor_task_queue::writes::copy(paths, "Delete from the trash", move || {
            let mut deleted = Vec::new();
            let mut failures = Failures::new();
            for path in gone {
                let objects = level_files::objects_beside(&path);
                let gone = virtual_fs::delete_path(&path).and_then(|()| match objects {
                    Some(objects) => virtual_fs::delete_path(&objects),
                    None => Ok(()),
                });
                match gone {
                    Ok(()) => deleted.push(path),
                    Err(error) => failures.push((path, format!("{error:#}"))),
                }
            }
            (deleted, failures)
        });
        cx.spawn_in(window, async move |drawer, cx| {
            // Cancelled only when the delete panicked; its task says why.
            let Ok((deleted, failures)) = done.await else {
                return;
            };
            let _ = drawer.update_in(cx, |drawer, window, cx| {
                open_tabs::deleted(&deleted, cx);
                report_deletes(&failures, window, cx);
                drawer.files_changed(cx);
            });
        })
        .detach();
    }

    fn offer_undo(&self, deletion: &Deletion, window: &mut Window, cx: &mut Context<Self>) {
        let message = match deletion.items.as_slice() {
            [item] => t!("FileManager.MovedToTrash", name = name_of(&item.path)),
            items => t!("FileManager.ItemsMovedToTrash", count = items.len()),
        };
        let drawer = cx.weak_entity();
        let folder = deletion.folder.clone();
        window.push_notification(
            Notification::info(message.to_string())
                .autohide_delay(UNDO_OFFER)
                .action(move |_window, cx| {
                    let (drawer, folder) = (drawer.clone(), folder.clone());
                    Button::new("undo-delete")
                        .debug_selector(|| "undo-delete".to_owned())
                        .label(t!("FileManager.UndoDelete").to_string())
                        .on_click(cx.listener(move |notification, _, window, cx| {
                            _ = drawer.update(cx, |drawer, cx| {
                                drawer.undo_deletion(&folder, window, cx);
                            });
                            notification.dismiss(window, cx);
                        }))
                }),
            cx,
        );
    }

    /// Undo the delete that used `folder` of the trash, whatever was done
    /// after it. One already undone is left alone.
    fn undo_deletion(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let restored = self
            .history
            .undo_entries_mut()
            .rev()
            .find_map(|edit| match edit {
                DrawerEdit::Delete(deletion) if deletion.folder == folder => {
                    Some(deletion.restore())
                }
                _ => None,
            });
        if let Some((restored, failures)) = restored {
            self.show_restored(restored, &failures, window, cx);
        }
    }

    /// Select what a delete's undo brought back.
    pub(crate) fn show_restored(
        &mut self,
        restored: Vec<PathBuf>,
        failures: &Failures,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        report(failures, "FileManager.RestoreFailed", window, cx);
        if !restored.is_empty() {
            self.selected_items = restored.into_iter().collect();
        }
        self.files_changed(cx);
    }
}

pub(crate) fn report_deletes(
    failures: &Failures,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    report(failures, "FileManager.DeleteFailed", window, cx);
}

/// One notification for all of `failures`, naming the first.
fn report(
    failures: &Failures,
    key: &str,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    for (path, error) in failures {
        tracing::warn!("{}: {error}", path.display());
    }
    let Some((path, error)) = failures.first() else {
        return;
    };
    let mut message = t!(key, name = name_of(path), error = error).to_string();
    if failures.len() > 1 {
        let _ = write!(message, " (+{})", failures.len() - 1);
    }
    window.push_notification(Notification::error(message).autohide(false), cx);
}

#[cfg(test)]
mod tests {
    use gpui::{
        div, AppContext as _, Entity, IntoElement, Modifiers, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext,
    };

    use super::*;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("Maps/Old")).unwrap();
        std::fs::write(root.join("Maps/Old/Yard.level"), "yard").unwrap();
        std::fs::write(root.join("Hero.class"), "hero").unwrap();
        (dir, root)
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_deleted_folder_comes_back_whole() {
        let (_dir, root) = project();
        // The file inside the folder is selected too: it goes with the folder.
        let paths = [
            root.join("Maps/Old/Yard.level"),
            root.join("Maps"),
            root.join("Hero.class"),
        ];
        let (deletion, failures) = Deletion::apply(&root, &paths);
        let mut deletion = deletion.unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        assert!(!root.join("Maps").exists() && !root.join("Hero.class").exists());
        assert_eq!(read(deletion.folder.join("Maps/Old/Yard.level")), "yard");

        let (restored, failures) = deletion.restore();
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(restored, [root.join("Maps"), root.join("Hero.class")]);
        assert_eq!(read(root.join("Maps/Old/Yard.level")), "yard");
        assert_eq!(read(root.join("Hero.class")), "hero");
        assert!(deletion.is_restored());

        let (deleted, failures) = deletion.reapply();
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(deleted, [root.join("Maps"), root.join("Hero.class")]);
        assert!(!root.join("Maps").exists() && !root.join("Hero.class").exists());
        deletion.restore();
        assert_eq!(read(root.join("Maps/Old/Yard.level")), "yard");
    }

    #[test]
    fn restoring_never_replaces_a_newer_file_and_remakes_the_folder() {
        let (_dir, root) = project();
        let (hero, _) = Deletion::apply(&root, &[root.join("Hero.class")]);
        std::fs::write(root.join("Hero.class"), "new hero").unwrap();
        let (restored, _) = hero.unwrap().restore();
        assert_eq!(restored, [root.join("Hero copy.class")]);
        assert_eq!(read(root.join("Hero.class")), "new hero");
        assert_eq!(read(root.join("Hero copy.class")), "hero");

        let (yard, _) = Deletion::apply(&root, &[root.join("Maps/Old/Yard.level")]);
        std::fs::remove_dir_all(root.join("Maps")).unwrap();
        yard.unwrap().restore();
        assert_eq!(read(root.join("Maps/Old/Yard.level")), "yard");
    }

    #[test]
    fn what_cannot_be_moved_is_reported_and_stays() {
        let (_dir, root) = project();
        let paths = [root.clone()];
        let (deletion, failures) = Deletion::apply(&root, &paths);
        assert!(deletion.is_none());
        assert_eq!(failures.len(), 1);
        let (deletion, failures) = Deletion::apply(&root, &[root.join("missing.txt")]);
        assert!(deletion.is_none());
        assert_eq!(failures.len(), 1);
        assert_eq!(read(root.join("Hero.class")), "hero");
    }

    #[test]
    fn two_deletes_of_one_name_keep_both() {
        let (_dir, root) = project();
        let hero = root.join("Hero.class");
        let (mut first, _) = Deletion::apply(&root, std::slice::from_ref(&hero));
        std::fs::write(&hero, "second").unwrap();
        let (mut second, _) = Deletion::apply(&root, std::slice::from_ref(&hero));
        second.as_mut().unwrap().restore();
        assert_eq!(read(hero), "second");
        first.as_mut().unwrap().restore();
        assert_eq!(read(root.join("Hero copy.class")), "hero");
    }

    /// The drawer as the editor hosts it: under the notifications.
    struct Host(Entity<FileManagerDrawer>);

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.0.clone())
                .children(ui::Root::render_notification_layer(window, cx))
        }
    }

    #[gpui::test]
    fn a_delete_is_undone_with_the_keys_and_from_its_notification(cx: &mut TestAppContext) {
        let (_dir, root) = project();
        cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
        });
        let mut drawer = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| FileManagerDrawer::new(Some(root.clone()), window, cx));
            drawer = Some(view.clone());
            let host = cx.new(|_| Host(view));
            ui::Root::new(host.into(), window, cx)
        });
        let drawer = drawer.unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let hero = root.join("Hero.class");
        let notices =
            |cx: &mut VisualTestContext| cx.update(|window, cx| window.notifications(cx).len());

        // Deleted, back with Ctrl+Z, deleted again with Ctrl+Y.
        drawer.update_in(&mut cx, |drawer, window, cx| {
            drawer.selected_items.insert(hero.clone());
            drawer.delete_paths(std::slice::from_ref(&hero), window, cx);
        });
        assert!(!hero.exists());
        assert_eq!(notices(&mut cx), 1, "the delete says so");
        drawer.update_in(&mut cx, crate::utils::history::handle_undo);
        assert_eq!(read(hero.clone()), "hero");
        drawer.update_in(&mut cx, |drawer, window, cx| {
            assert!(drawer.is_item_selected(&hero));
            crate::utils::history::handle_redo(drawer, window, cx);
        });
        assert!(!hero.exists());

        // Its notification's button brings it back as well.
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear());
            cx.run_until_parked();
        }
        let button = cx.debug_bounds("undo-delete").expect("the Undo button");
        cx.simulate_click(button.center(), Modifiers::default());
        assert!(hero.exists());
        drawer.update_in(&mut cx, |drawer, window, cx| {
            drawer.delete_paths(std::slice::from_ref(&hero), window, cx);
        });

        // The older of two deletes, undone from its own notification; Ctrl+Z
        // then takes back the newer one, and has nothing left after it.
        drawer.update_in(&mut cx, |drawer, window, cx| {
            let first = drawer.history.undo_entries().next_back().unwrap();
            let DrawerEdit::Delete(first) = first else {
                panic!("a delete")
            };
            let folder = first.folder.clone();
            drawer.delete_paths(&[root.join("Maps")], window, cx);
            drawer.undo_deletion(&folder, window, cx);
            assert!(hero.exists() && !root.join("Maps").exists());
            crate::utils::history::handle_undo(drawer, window, cx);
            assert!(root.join("Maps/Old/Yard.level").exists());
            crate::utils::history::handle_undo(drawer, window, cx);
            assert!(!drawer.history.can_undo());
        });
        assert!(hero.exists());
        // The notifications hide themselves.
        cx.executor().advance_clock(2 * UNDO_OFFER);
        cx.run_until_parked();
        assert_eq!(notices(&mut cx), 0);

        // What is deleted inside the trash is gone.
        let trash = root.join(TRASH_DIR);
        std::fs::write(trash.join("old.txt"), "old").unwrap();
        drawer.update_in(&mut cx, |drawer, window, cx| {
            drawer.delete_paths(&[trash.join("old.txt")], window, cx);
            assert!(!drawer.history.can_undo());
        });
        editor_task_queue::writes::wait();
        cx.run_until_parked();
        assert!(!trash.join("old.txt").exists());
    }
}
