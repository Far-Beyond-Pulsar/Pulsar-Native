//! Subscriptions to a file, or to all that is in a folder, on the local
//! project's existing recursive watcher.
//! Keep the index current immediately, but let a delete/replace save settle
//! before telling readers to reload the final file.

use notify::{Event, EventKind};
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Weak};
use std::time::{Duration, Instant};

type Callback = dyn Fn(&Touched) + Send + Sync;
type Table = Mutex<BTreeMap<PathBuf, Vec<Weak<Callback>>>>;
static WATCHES: Table = Mutex::new(BTreeMap::new());
/// Always locked after [`WATCHES`] where both are held.
static FOLDERS: Table = Mutex::new(BTreeMap::new());
const QUIET: Duration = Duration::from_millis(150);
/// A folder's files are written one after another, by a checkout or a sync, and
/// should be reported once. A guess at the longest pause between two of them.
const FOLDER_QUIET: Duration = Duration::from_millis(500);
/// The most paths that [`Touched::These`] names. The system drops events when
/// many come at once, and does not say so: `notify` gives Windows 16 KB for
/// them, about 100 events, and a replaced file makes about three. A burst that
/// may have been too large for that is [`Touched::All`].
const MOST_NAMED: usize = 32;

/// What changed in a watched folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Touched {
    /// Perhaps any of its files.
    All,
    /// These files and folders, by the path the system gave. A folder stands
    /// for all that is in it: when it is moved, its files are not named.
    These(BTreeSet<PathBuf>),
}

impl Default for Touched {
    /// Nothing.
    fn default() -> Self {
        Self::These(BTreeSet::new())
    }
}

impl Touched {
    /// Take in what `other` names too.
    pub fn add(&mut self, other: Self) {
        match other {
            Self::All => *self = Self::All,
            Self::These(others) => {
                if let Self::These(these) = self {
                    these.extend(others);
                }
            }
        }
    }

    fn name(&mut self, path: &Path) {
        if let Self::These(these) = self {
            these.insert(path.to_owned());
            if these.len() > MOST_NAMED {
                *self = Self::All;
            }
        }
    }
}

#[cfg(windows)]
fn path_key(path: &Path) -> PathBuf {
    let mut key = crate::file_index::normalize_absolute_path(path.to_owned());
    key.as_mut_os_string().make_ascii_lowercase();
    key
}

/// Dropping the subscription stops watching the file.
#[must_use]
pub struct FileWatch {
    table: &'static Table,
    path: PathBuf,
    callback: Arc<Callback>,
    /// The watched roots of the image that made this. A plugin library's own
    /// set is empty.
    roots: &'static super::Roots,
}

impl FileWatch {
    /// Whether a watcher reports the changes of this path: it is in a project
    /// that is watched, and is not among what the watcher leaves out (build
    /// output, caches). A remote project has no watcher.
    pub fn is_watched(&self) -> bool {
        let roots: Vec<PathBuf> = self.roots.lock().iter().cloned().collect();
        roots.iter().any(|root| {
            #[cfg(windows)]
            let root = &path_key(root);
            super::serves(root, &self.path)
        })
    }
}

/// [`watch_file`] as a pointer a host hands to code that may run in a plugin
/// library. A library has its own copy of this crate, so of the watched-file
/// table too, and no watcher thread serves that copy.
pub type WatchFile = fn(PathBuf, Box<dyn Fn() + Send + Sync>) -> FileWatch;

/// The [`WatchFile`] of the image that takes its address.
pub fn watch_file_boxed(path: PathBuf, callback: Box<dyn Fn() + Send + Sync>) -> FileWatch {
    watch_file(path, callback)
}

/// [`watch_folder`] as a pointer a host hands to code that may run in a plugin library.
pub type WatchFolder = fn(PathBuf, Box<dyn Fn(&Touched) + Send + Sync>) -> FileWatch;

/// The [`WatchFolder`] of the image that takes its address.
pub fn watch_folder_boxed(folder: PathBuf, cb: Box<dyn Fn(&Touched) + Send + Sync>) -> FileWatch {
    watch_folder(folder, cb)
}

/// Observe a local file under an indexed project, including creation, removal
/// and either endpoint of a rename. The callback runs on the index worker
/// after the burst, with no registry lock held. The file may no longer exist.
pub fn watch_file(path: PathBuf, callback: impl Fn() + Send + Sync + 'static) -> FileWatch {
    subscribe(&WATCHES, path, move |_| callback())
}

/// [`watch_file`] for everything in `folder`, at any depth. However many files
/// change in one burst, the callback runs once, half a second after the last,
/// and is told which. The folder need not exist yet, and may be a file.
pub fn watch_folder(
    folder: PathBuf,
    callback: impl Fn(&Touched) + Send + Sync + 'static,
) -> FileWatch {
    subscribe(&FOLDERS, folder, callback)
}

fn subscribe(
    table: &'static Table,
    path: PathBuf,
    callback: impl Fn(&Touched) + Send + Sync + 'static,
) -> FileWatch {
    #[cfg(windows)]
    let path = path_key(&path);
    let callback: Arc<Callback> = Arc::new(callback);
    let mut watches = table.lock();
    let entries = watches.entry(path.clone()).or_default();
    // A subscription dropped in another image could not take its entry out.
    entries.retain(|weak| weak.strong_count() > 0);
    entries.push(Arc::downgrade(&callback));
    drop(watches);
    FileWatch {
        table,
        path,
        callback,
        roots: super::watched_roots(),
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        let mut watches = self.table.lock();
        if let Some(entries) = watches.get_mut(&self.path) {
            let mine = Arc::downgrade(&self.callback);
            entries.retain(|weak| !weak.ptr_eq(&mine));
            if entries.is_empty() {
                watches.remove(&self.path);
            }
        }
    }
}

/// Changes of one subscribed path that are not reported yet.
struct Burst {
    /// When they are, unless more come.
    due: Instant,
    touched: Touched,
}

#[derive(Default)]
pub(super) struct Pending(BTreeMap<PathBuf, Burst>);

impl Pending {
    /// Wake only for index events, the next subscribed file's deadline, or
    /// `due` (a removal the index is holding back).
    pub(super) fn receive(
        &self,
        rx: &mpsc::Receiver<Event>,
        due: Option<Instant>,
    ) -> Option<Vec<Event>> {
        let first = match self.0.values().map(|it| it.due).chain(due).min() {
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
        let now = Instant::now();
        let watches = WATCHES.lock();
        let folders = FOLDERS.lock();
        if watches.is_empty() && folders.is_empty() {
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
            for named in &event.paths {
                let path = named;
                #[cfg(windows)]
                let path = &path_key(path);
                if watches.contains_key(path) {
                    self.wait(path, now + QUIET);
                }
                for folder in path.ancestors() {
                    if folders.contains_key(folder) {
                        self.wait(folder, now + FOLDER_QUIET).name(named);
                    }
                }
            }
        }
    }

    /// Report the subscribed `path` at `due`; what is to be said of it.
    fn wait(&mut self, path: &Path, due: Instant) -> &mut Touched {
        let burst = self.0.entry(path.to_owned()).or_insert_with(|| Burst {
            due,
            touched: Touched::default(),
        });
        burst.due = due;
        &mut burst.touched
    }

    pub(super) fn flush(&mut self) {
        let now = Instant::now();
        self.0.retain(|path, burst| {
            if burst.due > now {
                return true;
            }
            dispatch(path, &burst.touched);
            false
        });
    }
}

fn dispatch(path: &Path, touched: &Touched) {
    let of = |table: &Table| -> Vec<Arc<Callback>> {
        let watches = table.lock();
        let entries = watches.get(path).into_iter().flatten();
        entries.filter_map(Weak::upgrade).collect()
    };
    let mut callbacks = of(&WATCHES);
    callbacks.extend(of(&FOLDERS));
    for callback in callbacks {
        callback(touched);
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
    fn only_what_the_watcher_reports_is_watched() {
        let root = Path::new("/p");
        let serves = |path: &str| super::super::serves(root, Path::new(path));
        assert!(serves("/p/src/a.rs"));
        assert!(serves("/p/target/pulsar/scripts/door.psm"));
        assert!(!serves("/p/target/debug/build.rs"));
        assert!(!serves("/p/.pulsar/cache/a.bin"));
        assert!(!serves("/elsewhere/a.rs"));
    }

    #[test]
    fn a_folder_with_many_changed_files_is_reported_once() {
        let (told, calls) = mpsc::channel();
        let watch = watch_folder(PathBuf::from("/p/town.objects"), move |touched| {
            told.send(touched.clone()).unwrap();
        });
        let changed =
            |path: String| Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.into());
        let mut pending = Pending::default();
        let one = "/p/town.objects/ab/Inn.object";
        pending.note(&[changed(one.into())]);
        pending
            .0
            .values_mut()
            .for_each(|it| it.due = Instant::now());
        pending.flush();
        let these = Touched::These(BTreeSet::from([one.into()]));
        assert_eq!(calls.try_recv().unwrap(), these, "by its own name");
        for number in 0..1000 {
            pending.note(&[changed(format!("/p/town.objects/ab/{number}.object"))]);
        }
        pending.note(&[changed("/p/town.objects2/ab/1.object".into())]);
        assert_eq!(pending.0.len(), 1, "what is beside the folder is not in it");
        pending
            .0
            .values_mut()
            .for_each(|it| it.due = Instant::now());
        pending.flush();
        assert_eq!(calls.try_recv().unwrap(), Touched::All);
        assert!(calls.try_recv().is_err());
        drop(watch);
        pending.note(&[changed("/p/town.objects/ab/1.object".into())]);
        assert!(pending.0.is_empty(), "a dropped watch hears nothing");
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
        pending
            .0
            .values_mut()
            .for_each(|it| it.due = Instant::now());
        pending.flush();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        pending.note(&[Event::new(EventKind::Access(AccessKind::Read)).add_path(new)]);
        assert!(pending.0.is_empty());
    }
}
