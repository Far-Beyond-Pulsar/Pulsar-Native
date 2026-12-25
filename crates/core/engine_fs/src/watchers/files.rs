//! Exact-file subscriptions on the local project's existing recursive watcher.
//! Keep the index current immediately, but let a delete/replace save settle
//! before telling readers to reload the final file.

use notify::{Event, EventKind};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant};

type Callback = dyn Fn() + Send + Sync;
static WATCHES: Mutex<BTreeMap<PathBuf, Vec<Weak<Callback>>>> = Mutex::new(BTreeMap::new());
const QUIET: Duration = Duration::from_millis(150);

#[cfg(windows)]
fn path_key(path: &Path) -> PathBuf {
    let mut key = crate::file_index::normalize_absolute_path(path.to_owned());
    key.as_mut_os_string().make_ascii_lowercase();
    key
}

/// Dropping the subscription stops watching the file.
#[must_use]
pub struct FileWatch {
    path: PathBuf,
    callback: Arc<Callback>,
}

/// [`watch_file`] as a pointer a host hands to code that may run in a plugin
/// library. A library has its own copy of this crate, so of the watched-file
/// table too, and no watcher thread serves that copy.
pub type WatchFile = fn(PathBuf, Box<dyn Fn() + Send + Sync>) -> FileWatch;

/// The [`WatchFile`] of the image that takes its address.
pub fn watch_file_boxed(path: PathBuf, callback: Box<dyn Fn() + Send + Sync>) -> FileWatch {
    watch_file(path, callback)
}

/// Observe a local file under an indexed project, including creation, removal
/// and either endpoint of a rename. The callback runs on the index worker
/// after the burst, with no registry lock held. The file may no longer exist.
pub fn watch_file(path: PathBuf, callback: impl Fn() + Send + Sync + 'static) -> FileWatch {
    #[cfg(windows)]
    let path = path_key(&path);
    let callback: Arc<Callback> = Arc::new(callback);
    let mut watches = WATCHES.lock();
    let entries = watches.entry(path.clone()).or_default();
    // A subscription dropped in another image could not take its entry out.
    entries.retain(|weak| weak.strong_count() > 0);
    entries.push(Arc::downgrade(&callback));
    drop(watches);
    FileWatch { path, callback }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        let mut watches = WATCHES.lock();
        if let Some(entries) = watches.get_mut(&self.path) {
            let mine = Arc::downgrade(&self.callback);
            entries.retain(|weak| !weak.ptr_eq(&mine));
            if entries.is_empty() {
                watches.remove(&self.path);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Pending(BTreeMap<PathBuf, Instant>);

impl Pending {
    /// Wake only for index events, the next subscribed file's deadline, or
    /// `due` (a removal the index is holding back).
    pub(super) fn receive(
        &self,
        rx: &mpsc::Receiver<Event>,
        due: Option<Instant>,
    ) -> Option<Vec<Event>> {
        let first = match self.0.values().copied().chain(due).min() {
            None => rx.recv().ok()?,
            Some(deadline) => {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(event) => event,
                    Err(mpsc::RecvTimeoutError::Timeout) => return Some(Vec::new()),
                    Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                }
            }
        };
        Some(std::iter::once(first).chain(rx.try_iter()).collect())
    }

    pub(super) fn note(&mut self, events: &[Event]) {
        let deadline = Instant::now() + QUIET;
        let watches = WATCHES.lock();
        if watches.is_empty() {
            return;
        }
        for event in events {
            // Reading the file ourselves must never schedule another read.
            if !matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
            ) {
                continue;
            }
            for path in &event.paths {
                #[cfg(windows)]
                let path = &path_key(path);
                if watches.contains_key(path) {
                    self.0.insert(path.clone(), deadline);
                }
            }
        }
    }

    pub(super) fn flush(&mut self) {
        let now = Instant::now();
        self.0.retain(|path, deadline| {
            if *deadline > now {
                return true;
            }
            dispatch(path);
            false
        });
    }
}

fn dispatch(path: &Path) {
    let callbacks: Vec<_> = WATCHES
        .lock()
        .get(path)
        .into_iter()
        .flatten()
        .filter_map(Weak::upgrade)
        .collect();
    for callback in callbacks {
        callback();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, ModifyKind, RenameMode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn local_watcher_observes_an_atomic_save_at_the_destination() {
        use crate::{FsProvider, LocalFsProvider};
        use notify::{RecursiveMode, Watcher};
        let directory = tempfile::tempdir().unwrap();
        let root = crate::file_index::normalize_absolute_path(
            crate::virtual_fs::canonicalize(directory.path()).unwrap(),
        );
        let disk = LocalFsProvider::with_root(root.clone()).unwrap();
        let path = root.join("settings.toml");
        disk.write_file(&path, b"value = 1").unwrap();
        let (events, rx) = mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if let Ok(event) = event {
                let _ = events.send(event);
            }
        })
        .unwrap();
        watcher.watch(&root, RecursiveMode::Recursive).unwrap();
        let (loaded, result) = mpsc::channel();
        let file = path.clone();
        let _watch = watch_file(file.clone(), move || {
            loaded.send(disk.read_file(&file).unwrap()).unwrap();
        });
        LocalFsProvider::new()
            .write_file_atomically(&path, b"value = 2")
            .unwrap();

        let mut pending = Pending::default();
        let end = Instant::now() + Duration::from_secs(5);
        while pending.0.is_empty() {
            let event = rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .unwrap();
            pending.note(&[event]);
        }
        while !pending.0.is_empty() {
            assert!(Instant::now() < end, "file never settled");
            let events = pending.receive(&rx, None).unwrap();
            pending.note(&events);
            pending.flush();
        }
        assert_eq!(result.try_recv().unwrap(), b"value = 2");
        assert!(result.try_recv().is_err());
    }

    #[test]
    fn a_save_notifies_both_rename_ends_once_and_ignores_access_and_dropped_watches() {
        let old = PathBuf::from("/p/.settings.tmp");
        let new = PathBuf::from("/p/settings.toml");
        let calls = Arc::new(AtomicUsize::new(0));
        let count = |path| {
            let calls = calls.clone();
            watch_file(path, move || {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        };
        let _from = count(old.clone());
        let _to = count(new.clone());
        let duplicate = count(new.clone());
        let mut pending = Pending::default();
        pending.note(&[
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                .add_path(old)
                .add_path(new.clone()),
            Event::new(EventKind::Modify(ModifyKind::Any)).add_path(new.clone()),
        ]);
        drop(duplicate);
        assert_eq!(pending.0.len(), 2);
        pending.0.values_mut().for_each(|at| *at = Instant::now());
        pending.flush();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        pending.note(&[Event::new(EventKind::Access(AccessKind::Read)).add_path(new)]);
        assert!(pending.0.is_empty());
    }
}
