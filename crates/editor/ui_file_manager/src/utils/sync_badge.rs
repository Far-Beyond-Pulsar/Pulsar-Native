//! What the file browser shows about a file's place in a shared editing
//! session: the badge model and the watch that repaints a view when a badge it
//! drew has changed.
//!
//! The status itself is [`engine_fs::sync_status`]. Outside a session a lookup
//! costs one atomic load and the watch one more per second. During a session
//! only the rows a view actually drew are looked up again, so the cost does not
//! grow with the size of a folder or of the project.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use engine_fs::sync_status::{
    Direction, FileEditor, FileState, FileStatus, FolderStatus, SyncStatusStore,
};
use gpui::{Context, Task};

/// The least time between two looks at the store, however often it changes.
const COALESCE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncBadge {
    Authority,
    Synced,
    RemoteOnly,
    /// `percent` is whole, so a view does not repaint for every chunk.
    Syncing {
        upload: bool,
        percent: u8,
    },
    Modified,
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub sync: SyncBadge,
    /// For a folder, how many files are in `sync`'s state; `0` for a file.
    pub count: u32,
    /// Who is working on the file, by name. Empty for folders.
    pub editors: Vec<FileEditor>,
    /// Colours of the people working on the file or below the folder; a folder
    /// reports only the first few of its `people`.
    pub colors: Vec<u32>,
    pub people: u32,
    /// Files below a folder that someone is working on.
    pub being_edited: u32,
}

fn percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    ((u128::from(done.min(total)) * 100) / u128::from(total)) as u8
}

pub fn file_badge(status: &FileStatus) -> Badge {
    let sync = match status.state {
        FileState::Authority => SyncBadge::Authority,
        FileState::Cached => SyncBadge::Synced,
        FileState::RemoteOnly => SyncBadge::RemoteOnly,
        FileState::Syncing {
            direction,
            done,
            total,
        } => SyncBadge::Syncing {
            upload: direction == Direction::Upload,
            percent: percent(done, total),
        },
        FileState::Modified => SyncBadge::Modified,
        FileState::Conflict => SyncBadge::Conflict,
    };
    let colors: Vec<u32> = status.editors.iter().map(|e| e.color).collect();
    Badge {
        sync,
        count: 0,
        people: colors.len() as u32,
        colors,
        editors: status.editors.clone(),
        being_edited: 0,
    }
}

/// A folder shows what most needs attention below it: conflicts, then
/// transfers, then unsent changes, then files not downloaded.
pub fn folder_badge(folder: &FolderStatus) -> Badge {
    let (sync, count) = if folder.conflicts > 0 {
        (SyncBadge::Conflict, folder.conflicts)
    } else if folder.syncing > 0 {
        let percent = percent(folder.done_bytes, folder.total_bytes);
        (
            SyncBadge::Syncing {
                upload: false,
                percent,
            },
            folder.syncing,
        )
    } else if folder.modified > 0 {
        (SyncBadge::Modified, folder.modified)
    } else if folder.remote_only > 0 {
        (SyncBadge::RemoteOnly, folder.remote_only)
    } else {
        (SyncBadge::Synced, folder.files)
    };
    Badge {
        sync,
        count,
        editors: Vec::new(),
        colors: folder.colors().to_vec(),
        people: folder.participants,
        being_edited: folder.being_edited,
    }
}

/// The badge for a path; `folder_like` also covers folder-based assets (a
/// class folder listed as one file).
pub fn badge_of(store: &SyncStatusStore, path: &Path, folder_like: bool) -> Option<Badge> {
    if !store.is_active() {
        return None;
    }
    if folder_like {
        store.folder(path).map(|f| folder_badge(&f))
    } else {
        store.file(path).map(|f| file_badge(&f))
    }
}

/// The badge's hover text, one line per fact.
pub fn describe(badge: &Badge, folder: bool) -> String {
    let n = badge.count;
    let files = |n: u32| if n == 1 { "file" } else { "files" };
    let mut lines = vec![match badge.sync {
        SyncBadge::Authority => "Authoritative copy (you host this session)".to_string(),
        SyncBadge::Synced if folder => format!("{n} {} in sync", files(n)),
        SyncBadge::Synced => "In sync with the session".to_string(),
        SyncBadge::RemoteOnly if folder => format!("{n} {} not downloaded", files(n)),
        SyncBadge::RemoteOnly => "Not downloaded yet".to_string(),
        SyncBadge::Syncing { percent, .. } if folder => {
            format!("Syncing {n} {}: {percent}%", files(n))
        }
        SyncBadge::Syncing {
            upload: true,
            percent,
        } => format!("Uploading: {percent}%"),
        SyncBadge::Syncing { percent, .. } => format!("Downloading: {percent}%"),
        SyncBadge::Modified if folder => format!("{n} {} with unsent changes", files(n)),
        SyncBadge::Modified => "Changed here, not yet accepted by the host".to_string(),
        SyncBadge::Conflict if folder => format!("{n} {} in conflict", files(n)),
        SyncBadge::Conflict => "Conflict: changed on both sides".to_string(),
    }];
    if !badge.editors.is_empty() {
        let names: Vec<&str> = badge.editors.iter().map(|e| e.name.as_str()).collect();
        lines.push(format!("Working on it: {}", names.join(", ")));
    }
    if badge.being_edited > 0 {
        let n = badge.being_edited;
        let people = badge.people;
        let who = if people == 1 { "person" } else { "people" };
        lines.push(format!(
            "{n} {} being worked on by {people} {who}",
            files(n)
        ));
    }
    lines.join("\n")
}

type Shown = Rc<RefCell<HashMap<PathBuf, (bool, Option<Badge>)>>>;

/// The badges a view drew, and the watch that repaints it when one changes.
/// Dropping it (with the view) stops the watch.
pub struct SyncBadges {
    store: &'static SyncStatusStore,
    shown: Shown,
    /// Whether the last frame said editing is refused.
    locked: Rc<Cell<bool>>,
    subscription: u64,
    /// How often the watch repainted the view.
    #[cfg(test)]
    repaints: Rc<Cell<usize>>,
    _watch: Task<()>,
}

impl Drop for SyncBadges {
    fn drop(&mut self) {
        self.store.unsubscribe(self.subscription);
    }
}

impl SyncBadges {
    pub fn new<V: 'static>(cx: &mut Context<V>) -> Self {
        Self::watching(engine_fs::sync_status::store(), cx)
    }

    pub fn watching<V: 'static>(store: &'static SyncStatusStore, cx: &mut Context<V>) -> Self {
        let shown = Shown::default();
        let watched = shown.clone();
        let locked = Rc::new(Cell::new(false));
        let drawn_locked = locked.clone();
        // One slot: any number of changes wakes the watch once. The store calls
        // this on the thread making the change.
        let (changes, changed_rx) = smol::channel::bounded(1);
        let subscription = store.subscribe(move || {
            let _ = changes.try_send(());
        });
        #[cfg(test)]
        let repaints = Rc::new(Cell::new(0));
        #[cfg(test)]
        let counted = repaints.clone();
        let watch = cx.spawn(async move |view, cx| {
            while changed_rx.recv().await.is_ok() {
                let changed = drawn_locked.get() == store.may_edit()
                    || watched
                        .borrow()
                        .iter()
                        .any(|(path, (folder, drawn))| badge_of(store, path, *folder) != *drawn);
                if changed {
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                    #[cfg(test)]
                    counted.set(counted.get() + 1);
                }
                cx.background_executor().timer(COALESCE).await;
            }
        });
        Self {
            store,
            shown,
            locked,
            subscription,
            #[cfg(test)]
            repaints,
            _watch: watch,
        }
    }

    /// Whether this machine may change the project, for a view that says so.
    pub fn may_edit(&self) -> bool {
        let may = self.store.may_edit();
        self.locked.set(!may);
        may
    }

    /// Rows of the last frame that had a badge.
    #[cfg(test)]
    pub(crate) fn drawn_badges(&self) -> usize {
        self.shown
            .borrow()
            .values()
            .filter(|(_, badge)| badge.is_some())
            .count()
    }

    /// The badge the last frame drew for `path`.
    #[cfg(test)]
    pub(crate) fn drawn_badge(&self, path: &Path) -> Option<SyncBadge> {
        let shown = self.shown.borrow();
        shown.get(path)?.1.as_ref().map(|badge| badge.sync)
    }

    /// How often a changed badge repainted the view. Its other repaints (a
    /// listing or an import state that arrives) are not counted.
    #[cfg(test)]
    pub(crate) fn repaints(&self) -> usize {
        self.repaints.get()
    }

    /// Forget the rows of the last frame; call at the start of `render`.
    pub fn begin_frame(&self) {
        self.shown.borrow_mut().clear();
    }

    /// The badge of a row being drawn.
    pub fn badge(&self, path: &Path, folder_like: bool) -> Option<Badge> {
        let badge = badge_of(self.store, path, folder_like);
        self.shown
            .borrow_mut()
            .insert(path.to_path_buf(), (folder_like, badge.clone()));
        badge
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> &'static SyncStatusStore {
        let store: &'static SyncStatusStore = Box::leak(Box::default());
        store.begin(Path::new("/p"));
        store
    }

    #[test]
    fn a_folder_shows_what_most_needs_attention() {
        let store = store();
        let dir = Path::new("/p/a");
        store.set_state(Path::new("/p/a/one"), FileState::Cached);
        assert_eq!(badge_of(store, dir, true).unwrap().sync, SyncBadge::Synced);
        store.set_state(Path::new("/p/a/two"), FileState::RemoteOnly);
        assert_eq!(
            badge_of(store, dir, true).unwrap().sync,
            SyncBadge::RemoteOnly
        );
        store.set_state(Path::new("/p/a/three"), FileState::Modified);
        assert_eq!(
            badge_of(store, dir, true).unwrap().sync,
            SyncBadge::Modified
        );
        store.set_state(
            Path::new("/p/a/two"),
            FileState::Syncing {
                direction: Direction::Download,
                done: 1,
                total: 4,
            },
        );
        assert_eq!(
            badge_of(store, dir, true).unwrap().sync,
            SyncBadge::Syncing {
                upload: false,
                percent: 25
            }
        );
        store.set_state(Path::new("/p/a/one"), FileState::Conflict);
        let badge = badge_of(store, dir, true).unwrap();
        assert_eq!((badge.sync, badge.count), (SyncBadge::Conflict, 1));
    }

    #[test]
    fn a_file_keeps_who_is_working_on_it() {
        let store = store();
        let path = Path::new("/p/s.lua");
        store.set_state(path, FileState::Modified);
        store.set_editors(
            path,
            vec![FileEditor {
                participant: 2,
                name: "Ana".into(),
                color: 0xff0000,
            }],
        );
        let badge = badge_of(store, path, false).unwrap();
        assert_eq!(badge.sync, SyncBadge::Modified);
        assert!(describe(&badge, false).contains("Working on it: Ana"));
        assert_eq!(badge_of(store, Path::new("/p/other"), false), None);
    }

    #[test]
    fn a_folder_carries_the_colours_of_those_below_it() {
        let store = store();
        let editor = |participant, color| FileEditor {
            participant,
            name: "p".into(),
            color,
        };
        for (path, editors) in [
            ("/p/a/one", vec![editor(1, 0x10), editor(2, 0x20)]),
            ("/p/a/b/two", vec![editor(2, 0x20)]),
        ] {
            store.set_state(Path::new(path), FileState::Cached);
            store.set_editors(Path::new(path), editors);
        }
        let badge = badge_of(store, Path::new("/p/a"), true).unwrap();
        assert_eq!((badge.people, badge.colors), (2, vec![0x10, 0x20]));
    }

    #[test]
    fn large_transfers_do_not_overflow_the_percentage() {
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(9, 4), 100);
    }
}
