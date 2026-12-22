//! Telling a person when the host's version replaced theirs
//! ([`SyncNotice::Overruled`]), with the way to the copy that was kept.
//!
//! The read-only banner owns this, so notices are taken for as long as the
//! editor is open, whether or not a join screen is.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::sync_status::{SyncNotice, SyncStatusStore};
use engine_fs::virtual_fs;
use gpui::prelude::*;
use gpui::*;
use ui::{button::Button, notification::Notification, ContextModal as _, Sizable as _};
use ui_common::in_task::InTask as _;

use super::read_only_banner::ProjectRoot;

/// Past this many at once, one notification stands for all of them.
const SEPARATE: usize = 3;

/// Show a file in the system's file manager.
pub(crate) type Reveal = Rc<dyn Fn(&Path, &mut App)>;

pub(crate) struct OverruledNotices {
    store: &'static SyncStatusStore,
    subscription: u64,
    project: ProjectRoot,
    reveal: Reveal,
    lookup: Option<Task<()>>,
    _watch: Task<()>,
}

/// " in <folder>", keeping only the last two parts of a deep one.
fn place_of(folder: &str) -> String {
    let parts: Vec<&str> = folder.split('/').collect();
    match parts.len() {
        _ if folder.is_empty() => String::new(),
        0..=2 => format!(" in {folder}"),
        n => format!(" in \u{2026}/{}", parts[n - 2..].join("/")),
    }
}

/// The newest trashed copy of `path`, or the sync trash when none is there.
fn kept_copy(root: &Path, path: &str) -> PathBuf {
    let trash = root.join(".pulsar/trash/sync");
    let exists = |p: &Path| virtual_fs::exists(p).unwrap_or(false);
    // One folder per run, named by the time it started.
    let mut runs: Vec<(u64, String)> = virtual_fs::list_dir(&trash)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.is_dir)
        .filter_map(|entry| Some((entry.name.parse().ok()?, entry.name)))
        .collect();
    runs.sort_unstable_by(|a, b| b.cmp(a));
    for (_, run) in runs {
        let first = trash.join(run).join(path);
        if !exists(&first) {
            continue;
        }
        // Later copies of a run are numbered `~2`, `~3` and so on.
        let mut newest = first.clone();
        for n in 2.. {
            let mut next = first.clone().into_os_string();
            next.push(format!("~{n}"));
            let next = PathBuf::from(next);
            if !exists(&next) {
                break;
            }
            newest = next;
        }
        return newest;
    }
    trash
}

impl OverruledNotices {
    pub(crate) fn new(
        store: &'static SyncStatusStore,
        project: ProjectRoot,
        reveal: Reveal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (changes, changed) = smol::channel::bounded(1);
        let subscription = store.subscribe(move || {
            let _ = changes.try_send(());
        });
        // Also whatever was raised before anyone listened.
        let watch = cx.spawn_in(window, async move |this, cx| loop {
            if this
                .update_in(cx, |this, window, cx| this.show(window, cx))
                .is_err()
                || changed.recv().await.is_err()
            {
                break;
            }
        });
        Self {
            store,
            subscription,
            project,
            reveal,
            lookup: None,
            _watch: watch,
        }
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut paths: Vec<String> = self
            .store
            .take_notices()
            .into_iter()
            .map(|SyncNotice::Overruled { path }| path)
            .collect();
        paths.dedup();
        if paths.len() > SEPARATE {
            let message = format!(
                "{} files were also changed by others. Your versions are kept in .pulsar/trash.",
                paths.len()
            );
            window.push_notification(self.notice("", message, "Show kept copies", cx), cx);
            return;
        }
        for path in paths {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
            let place = place_of(folder);
            let message = format!("{name}{place} was also changed by someone else. Yours is kept.");
            window.push_notification(self.notice(&path, message, "Show kept copy", cx), cx);
        }
    }

    /// `path` empty: the whole trash of this project.
    fn notice(
        &self,
        path: &str,
        message: String,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> Notification {
        struct Overruled;
        let this = cx.weak_entity();
        let path = path.to_owned();
        Notification::warning(message)
            .id1::<Overruled>(SharedString::from(path.clone()))
            .title("The host's version won")
            .autohide(false)
            .action(move |_, _| {
                let (this, path) = (this.clone(), path.clone());
                Button::new("overruled-show")
                    .label(label)
                    .small()
                    .on_click(move |_, _, cx| {
                        let path = path.clone();
                        let _ = this.update(cx, |this, cx| this.show_kept(path, cx));
                    })
            })
    }

    fn show_kept(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(root) = (self.project)() else {
            return;
        };
        self.lookup = Some(cx.in_task(
            TaskDescription::new("Find the kept copy", "session", TaskDuration::Short),
            move |_| {
                if path.is_empty() {
                    root.join(".pulsar/trash/sync")
                } else {
                    kept_copy(&root, &path)
                }
            },
            |this, found, cx| (this.reveal)(&found, cx),
        ));
    }
}

impl Drop for OverruledNotices {
    fn drop(&mut self) {
        self.store.unsubscribe(self.subscription);
    }
}

#[cfg(test)]
mod tests {
    use super::{kept_copy, place_of};

    #[test]
    fn deep_folders_are_shortened() {
        assert_eq!(place_of(""), "");
        assert_eq!(place_of("a/b"), " in a/b");
        assert_eq!(place_of("a/b/c/d"), " in \u{2026}/c/d");
    }

    #[test]
    fn the_newest_kept_copy_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join(".pulsar/trash/sync");
        assert_eq!(kept_copy(dir.path(), "a/b.txt"), trash);
        for file in ["5/a/b.txt", "40/a/b.txt", "40/a/b.txt~2", "100/other.txt"] {
            let file = trash.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"x").unwrap();
        }
        assert_eq!(kept_copy(dir.path(), "a/b.txt"), trash.join("40/a/b.txt~2"));
    }
}
