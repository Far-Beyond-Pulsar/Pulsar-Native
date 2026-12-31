//! Where each project file stands in a shared session: authoritative here,
//! a matching local copy, only on the authority, in transfer, ahead of it or
//! in conflict, and who is working on it.
//!
//! One store ([`store`]) the whole engine reads. Outside a session it is empty
//! and a query costs one atomic load. A UI compares [`SyncStatusStore::generation`]
//! to learn whether anything changed, then asks only about what it shows.
//! Folders are summarised as entries change, so asking about one does not walk
//! its files. Nothing is written to disk.
//!
//! Paths are project relative with forward slashes; an absolute path under the
//! session's root is accepted too.
//!
//! The store is also how the editor and the sync engine ([`crate::sync`]) talk:
//! the engine publishes the phase, progress and join plan and answers
//! [`SyncStatusStore::may_edit`]; the UI sends [`SyncCommand`]s; the filesystem
//! layer reports what was written.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};

use crate::sync_plan::{Choice, SyncPlan};

/// Where this machine's session stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionPhase {
    /// Not in a session.
    #[default]
    Idle,
    Connecting,
    /// Reading and hashing the local project.
    Scanning,
    /// Exchanging manifests with the authority.
    Comparing,
    /// The plan ([`SyncStatusStore::plan`]) waits for [`SyncCommand::Accept`].
    AwaitingAccept,
    Transferring,
    /// Synced: editing is allowed.
    Ready,
    Disconnected,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncProgress {
    pub phase: SessionPhase,
    /// The join's downloads.
    pub files_done: u32,
    pub files_total: u32,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Conflicts waiting for a person, in the plan or since.
    pub conflicts: u32,
    /// Local saves the authority has not confirmed yet.
    pub pending_uploads: u32,
    /// Files that could not be synced, and why.
    pub failures: Vec<(String, String)>,
    /// A file being downloaded; empty when none is.
    pub current: String,
    /// Moves each time a newly made plan is put up for review (not when
    /// choices are applied to it). Still [`SessionPhase::AwaitingAccept`] with
    /// another value after [`SyncCommand::Accept`] means: review again.
    pub review: u32,
}

/// What the editor asks of the sync engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncCommand {
    /// Settle a conflict (`path: None`: all of them), in the plan or a later one.
    Choose {
        path: Option<String>,
        choice: Choice,
    },
    /// Carry out the join plan; ignored while it has conflicts.
    Accept,
    /// Move this file to the front of the transfers.
    Prioritize(String),
    /// Fetch the authority's copy of a planned or conflicting file, then found
    /// at [`SyncStatusStore::theirs_copy`].
    Preview(String),
    /// Stop the accepted plan's transfers and put a plan up for review again.
    /// Files already in place stay, partial downloads are resumed by the next
    /// accept. Ignored when no accepted plan is running.
    Stop,
    /// Look for changes made outside the editor now.
    Rescan,
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// Something the person should be told once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncNotice {
    /// In authority-is-law mode this file was changed here and by someone
    /// else: the authority's version is in place, ours is in the trash.
    Overruled { path: String },
}

/// Notices kept while nobody takes them.
const NOTICES: usize = 256;

/// Which way a transfer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Download,
    Upload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    /// This machine holds the authoritative copy.
    Authority,
    /// A local copy that matches the authority's.
    Cached,
    /// The authority has it; it was not downloaded.
    RemoteOnly,
    /// In transfer. `done` and `total` are bytes.
    Syncing {
        direction: Direction,
        done: u64,
        total: u64,
    },
    /// The local copy is ahead; the authority has not accepted it yet.
    Modified,
    /// Both sides changed it; a person has to choose.
    Conflict,
}

/// Someone working on a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEditor {
    pub participant: u32,
    pub name: String,
    /// `0x00RRGGBB`.
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStatus {
    pub state: FileState,
    pub editors: Vec<FileEditor>,
}

/// What a folder holds, counted over every file below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderStatus {
    pub files: u32,
    pub remote_only: u32,
    pub syncing: u32,
    pub modified: u32,
    pub conflicts: u32,
    /// Files someone is working on.
    pub being_edited: u32,
    /// Bytes moved and to move by the transfers below.
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Participants working on files below, each counted once.
    pub participants: u32,
    colors: [u32; FOLDER_COLORS],
}

/// Participant colours a folder reports.
const FOLDER_COLORS: usize = 4;

impl FolderStatus {
    /// The colours (`0x00RRGGBB`) of the first few participants working below.
    pub fn colors(&self) -> &[u32] {
        &self.colors[..(self.participants as usize).min(FOLDER_COLORS)]
    }

    fn count(&mut self, entry: &FileStatus, add: bool) {
        let step = |n: &mut u32, on: bool| {
            if on {
                *n = if add { *n + 1 } else { n.saturating_sub(1) };
            }
        };
        step(&mut self.files, true);
        step(&mut self.remote_only, entry.state == FileState::RemoteOnly);
        step(
            &mut self.syncing,
            matches!(entry.state, FileState::Syncing { .. }),
        );
        step(&mut self.modified, entry.state == FileState::Modified);
        step(&mut self.conflicts, entry.state == FileState::Conflict);
        step(&mut self.being_edited, !entry.editors.is_empty());
        if let FileState::Syncing { done, total, .. } = entry.state {
            let apply = |sum: &mut u64, v: u64| {
                *sum = if add {
                    sum.saturating_add(v)
                } else {
                    sum.saturating_sub(v)
                }
            };
            apply(&mut self.done_bytes, done);
            apply(&mut self.total_bytes, total);
        }
    }
}

#[derive(Default)]
struct Inner {
    /// The session's project root, normalised.
    root: String,
    authority: bool,
    files: HashMap<String, FileStatus>,
    /// Keyed by folder path; `""` is the project.
    folders: HashMap<String, Folder>,
}

#[derive(Default)]
struct Folder {
    status: FolderStatus,
    /// Participant and colour to the files they work on below.
    editors: BTreeMap<(u32, u32), u32>,
}

impl Inner {
    fn key(&self, path: &Path) -> Option<String> {
        let mut text = path.to_string_lossy().replace('\\', "/");
        if path.is_absolute() || text.starts_with('/') {
            let plain = text.strip_prefix("//?/").unwrap_or(&text);
            let head = plain.get(..self.root.len())?;
            let same = if cfg!(windows) {
                head.eq_ignore_ascii_case(&self.root)
            } else {
                head == self.root
            };
            if !same {
                return None;
            }
            text = plain[self.root.len()..].to_owned();
            if !text.is_empty() && !text.starts_with('/') {
                return None; // a sibling whose name starts like the root
            }
        }
        let text = text.trim_start_matches("./").trim_matches('/');
        Some(text.to_owned())
    }

    fn account(&mut self, key: &str, entry: &FileStatus, add: bool) {
        for folder in ancestors(key) {
            let summary = self.folders.entry(folder.to_owned()).or_default();
            summary.status.count(entry, add);
            for editor in &entry.editors {
                let key = (editor.participant, editor.color);
                let files = summary.editors.entry(key).or_default();
                *files = if add {
                    *files + 1
                } else {
                    files.saturating_sub(1)
                };
                if *files == 0 {
                    summary.editors.remove(&key);
                }
            }
            if summary.status.files == 0 {
                self.folders.remove(folder);
            }
        }
    }

    /// Change the entry at `key` (`None` removes it). Returns whether anything changed.
    fn put(&mut self, key: String, next: Option<FileStatus>) -> bool {
        if self.files.get(&key) == next.as_ref() {
            return false;
        }
        if let Some(old) = self.files.remove(&key) {
            self.account(&key, &old, false);
        }
        if let Some(new) = next {
            self.account(&key, &new, true);
            self.files.insert(key, new);
        }
        true
    }
}

/// `""`, `a`, `a/b` for `a/b/c`.
fn ancestors(key: &str) -> impl Iterator<Item = &str> {
    std::iter::once("").chain(key.match_indices('/').map(move |(i, _)| &key[..i]))
}

#[derive(Default)]
pub struct SyncStatusStore {
    active: AtomicBool,
    generation: AtomicU64,
    /// A participant whose copy is not synced.
    locked: AtomicBool,
    /// The session's host lets this participant look, but not change.
    view_only: AtomicBool,
    /// Locked because the project is a participant's copy and no session runs.
    offline: AtomicBool,
    inner: RwLock<Inner>,
    progress: RwLock<SyncProgress>,
    plan: RwLock<Option<Arc<SyncPlan>>>,
    commands: Mutex<Vec<SyncCommand>>,
    notices: Mutex<Vec<SyncNotice>>,
    writes: Mutex<Vec<String>>,
    /// `None`: the authority deleted the file.
    theirs: RwLock<HashMap<String, Option<PathBuf>>>,
    waker: RwLock<Option<Waker>>,
    listeners: RwLock<Vec<(u64, Waker)>>,
    next_listener: AtomicU64,
}

impl SyncStatusStore {
    /// Join a session on the project at `root` as a participant, forgetting
    /// any earlier one. Editing is refused until [`Self::set_ready`].
    pub fn begin(&self, root: &Path) {
        self.start(root, false);
    }

    /// Host a session on the project at `root`: its files are the authority's,
    /// and editing is always allowed.
    pub fn begin_authority(&self, root: &Path) {
        self.start(root, true);
    }

    /// A participant's copy opened or left without a session: nothing may be
    /// edited until one is joined again.
    pub fn lock_offline(&self, root: &Path) {
        self.start(root, false);
        self.offline.store(true, Ordering::Release);
        self.update_progress(|p| p.phase = SessionPhase::Disconnected);
    }

    /// Whether the lock is [`Self::lock_offline`]'s.
    pub fn is_offline(&self) -> bool {
        self.offline.load(Ordering::Acquire)
    }

    fn start(&self, root: &Path, authority: bool) {
        self.offline.store(false, Ordering::Release);
        let root = root.to_string_lossy().replace('\\', "/");
        let mut inner = self.inner.write();
        *inner = Inner {
            root: root
                .strip_prefix("//?/")
                .unwrap_or(&root)
                .trim_end_matches('/')
                .to_owned(),
            authority,
            ..Inner::default()
        };
        self.reset();
        self.view_only.store(false, Ordering::Release);
        self.locked.store(!authority, Ordering::Release);
        self.active.store(true, Ordering::Release);
        drop(inner);
        self.bump();
    }

    fn reset(&self) {
        *self.progress.write() = SyncProgress::default();
        *self.plan.write() = None;
        self.commands.lock().clear();
        self.notices.lock().clear();
        self.writes.lock().clear();
        self.theirs.write().clear();
    }

    /// Leave the session: no file has a status.
    pub fn end(&self) {
        let mut inner = self.inner.write();
        *inner = Inner::default();
        self.offline.store(false, Ordering::Release);
        self.reset();
        self.view_only.store(false, Ordering::Release);
        self.locked.store(false, Ordering::Release);
        self.active.store(false, Ordering::Release);
        drop(inner);
        self.bump();
    }

    /// Whether this machine may change the project: always outside a session
    /// and for the authority; for a participant only once their copy is synced,
    /// and only while the host lets them.
    pub fn may_edit(&self) -> bool {
        self.is_synced() && !self.is_view_only()
    }

    /// Whether this machine's copy follows the session: always outside one and
    /// for the authority. A participant who may only look is synced too.
    pub fn is_synced(&self) -> bool {
        !self.locked.load(Ordering::Acquire)
    }

    /// Whether the host lets this participant only look.
    pub fn is_view_only(&self) -> bool {
        self.view_only.load(Ordering::Acquire)
    }

    /// The host's choice for this participant. The authority is never view only.
    pub fn set_view_only(&self, view_only: bool) {
        let inner = self.inner.read();
        if !self.is_active() || inner.authority {
            return;
        }
        if self.view_only.swap(view_only, Ordering::AcqRel) != view_only {
            drop(inner);
            self.bump();
        }
    }

    /// The sync engine's verdict on a participant's copy.
    pub fn set_ready(&self, ready: bool) {
        let inner = self.inner.read();
        if !self.is_active() || inner.authority {
            return;
        }
        if self.locked.swap(!ready, Ordering::AcqRel) == ready {
            drop(inner);
            self.bump();
        }
    }

    pub fn progress(&self) -> SyncProgress {
        self.progress.read().clone()
    }

    pub fn update_progress(&self, change: impl FnOnce(&mut SyncProgress)) {
        let mut progress = self.progress.write();
        let before = progress.clone();
        change(&mut progress);
        if *progress != before {
            drop(progress);
            self.bump();
        }
    }

    /// The join plan, while there is one.
    pub fn plan(&self) -> Option<Arc<SyncPlan>> {
        self.plan.read().clone()
    }

    pub fn set_plan(&self, plan: Option<SyncPlan>) {
        *self.plan.write() = plan.map(Arc::new);
        self.bump();
    }

    /// Where the authority's copy of `path` was put aside, after
    /// [`SyncCommand::Preview`]. Read it only; the engine moves it on accept.
    pub fn theirs_copy(&self, path: &str) -> Option<PathBuf> {
        self.theirs.read().get(path).cloned().flatten()
    }

    pub fn set_theirs(&self, path: &str, copy: Option<PathBuf>) {
        self.theirs.write().insert(path.to_owned(), copy);
        self.bump();
    }

    /// The authority's copy of a planned or conflicting file (`None`: it
    /// deleted it), asking the engine for it. Blocks until it is here, so call
    /// it from a task other than the one driving the engine.
    pub fn read_theirs(&self, path: &str, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
        self.theirs.write().remove(path);
        self.send(SyncCommand::Preview(path.to_owned()));
        let started = Instant::now();
        while self.is_active() && started.elapsed() < timeout {
            let found = self.theirs.read().get(path).cloned();
            match found {
                Some(None) => return Ok(None),
                Some(Some(copy)) => {
                    return crate::virtual_fs::read_file(&copy)
                        .map(Some)
                        .map_err(|e| e.to_string());
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        Err(format!("the session's copy of {path} did not arrive"))
    }

    /// Call `listener` after every change, on the thread that made it: it must
    /// be quick and not block (wake a task, set a flag). Changes come in bursts.
    pub fn subscribe(&self, listener: impl Fn() + Send + Sync + 'static) -> u64 {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        self.listeners.write().push((id, Arc::new(listener)));
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        self.listeners.write().retain(|(at, _)| *at != id);
    }

    /// Tell the person something; listeners are called.
    pub fn notify(&self, notice: SyncNotice) {
        let mut notices = self.notices.lock();
        if notices.len() < NOTICES {
            notices.push(notice);
        }
        drop(notices);
        self.bump();
    }

    /// The notices since the last call, for whoever shows them.
    pub fn take_notices(&self) -> Vec<SyncNotice> {
        std::mem::take(&mut *self.notices.lock())
    }

    /// Ask the sync engine for something.
    pub fn send(&self, command: SyncCommand) {
        if self.is_active() {
            self.commands.lock().push(command);
            self.wake();
        }
    }

    pub fn take_commands(&self) -> Vec<SyncCommand> {
        std::mem::take(&mut *self.commands.lock())
    }

    /// The project-relative form of `path` when it is inside the session's project.
    pub fn relative(&self, path: &Path) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        self.inner.read().key(path)
    }

    /// A file or folder of the project was written, renamed or deleted here.
    pub fn note_write(&self, path: &str) {
        let guest = !self.inner.read().authority;
        // A conflict stays one until it is settled, however often it is saved.
        if guest
            && self
                .file(Path::new(path))
                .is_some_and(|f| f.state != FileState::Conflict)
        {
            self.set_state(Path::new(path), FileState::Modified);
        }
        self.writes.lock().push(path.to_owned());
        self.wake();
    }

    pub fn take_writes(&self) -> Vec<String> {
        std::mem::take(&mut *self.writes.lock())
    }

    /// Called whenever there is a command or a write to act on, so the engine's
    /// task can run at once instead of on its next tick. It must not block.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *self.waker.write() = Some(Arc::new(waker));
    }

    fn wake(&self) {
        let waker = self.waker.read().clone();
        if let Some(waker) = waker {
            waker();
        }
    }

    /// Whether the project's files are this machine's to add to: outside a
    /// session and for the authority. A participant's own writes are its
    /// copy's, and two machines that append to one file part it.
    pub fn owns_files(&self) -> bool {
        !self.is_active() || self.inner.read().authority
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Changes whenever any status does.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let listeners: Vec<Waker> = self
            .listeners
            .read()
            .iter()
            .map(|(_, l)| l.clone())
            .collect();
        listeners.iter().for_each(|listener| listener());
    }

    /// Set the state of many files under one lock (a manifest). Who is working
    /// on each is kept. Paths outside the project are ignored.
    pub fn set_states<'a>(&self, states: impl IntoIterator<Item = (&'a Path, FileState)>) {
        if !self.is_active() {
            return;
        }
        let mut inner = self.inner.write();
        let mut changed = false;
        for (path, state) in states {
            let Some(key) = inner.key(path).filter(|k| !k.is_empty()) else {
                continue;
            };
            let editors = inner
                .files
                .get(&key)
                .map(|f| f.editors.clone())
                .unwrap_or_default();
            changed |= inner.put(key, Some(FileStatus { state, editors }));
        }
        if changed {
            drop(inner);
            self.bump();
        }
    }

    pub fn set_state(&self, path: &Path, state: FileState) {
        self.set_states([(path, state)]);
    }

    /// Who is working on a file the session knows.
    pub fn set_editors(&self, path: &Path, editors: Vec<FileEditor>) {
        if !self.is_active() {
            return;
        }
        let mut inner = self.inner.write();
        let Some(key) = inner.key(path) else { return };
        let Some(state) = inner.files.get(&key).map(|f| f.state) else {
            return;
        };
        if inner.put(key, Some(FileStatus { state, editors })) {
            drop(inner);
            self.bump();
        }
    }

    /// The file left the project.
    pub fn remove(&self, path: &Path) {
        if !self.is_active() {
            return;
        }
        let mut inner = self.inner.write();
        let Some(key) = inner.key(path) else { return };
        if inner.put(key, None) {
            drop(inner);
            self.bump();
        }
    }

    pub fn file(&self, path: &Path) -> Option<FileStatus> {
        if !self.is_active() {
            return None;
        }
        let inner = self.inner.read();
        inner.files.get(&inner.key(path)?).cloned()
    }

    pub fn folder(&self, path: &Path) -> Option<FolderStatus> {
        if !self.is_active() {
            return None;
        }
        let inner = self.inner.read();
        let folder = inner.folders.get(&inner.key(path)?)?;
        let mut status = folder.status;
        let mut last = None;
        for &(participant, color) in folder.editors.keys() {
            if last.replace(participant) == Some(participant) {
                continue;
            }
            if let Some(slot) = status.colors.get_mut(status.participants as usize) {
                *slot = color;
            }
            status.participants += 1;
        }
        Some(status)
    }
}

fn shared() -> &'static Arc<SyncStatusStore> {
    static STORE: OnceLock<Arc<SyncStatusStore>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

/// The engine's store: in a plugin library, the host's once attached.
pub fn store() -> &'static SyncStatusStore {
    match HOST_STORE.get().copied() {
        Some(host) => host,
        None => shared(),
    }
}

// ── Plugin libraries ────────────────────────────────────────────────────────
//
// A library built with its own copy of this crate would otherwise see no
// session, and write past the edit lock.

/// The symbol [`export_sync_status_attach!`] exports.
pub const ATTACH_SYMBOL: &str = "_plugin_attach_sync_status";

/// The host's store, bound in a plugin library's copy of this crate.
static HOST_STORE: OnceLock<&'static SyncStatusStore> = OnceLock::new();

/// What the host hands a plugin library: its store, with the layout it was
/// built with.
#[repr(C)]
struct HostStore {
    layout: u64,
    store: *const SyncStatusStore,
}

// SAFETY: `store` points to the process's store, a `static` that is never moved
// or dropped, and `SyncStatusStore` is `Sync`.
unsafe impl Send for HostStore {}
// SAFETY: as above.
unsafe impl Sync for HostStore {}

fn layout() -> u64 {
    ((std::mem::size_of::<SyncStatusStore>() as u64) << 8)
        | std::mem::align_of::<SyncStatusStore>() as u64
}

/// The host's store for a plugin library. It lives for the process.
pub fn export_host_store() -> *const std::ffi::c_void {
    static EXPORTED: OnceLock<HostStore> = OnceLock::new();
    let exported = EXPORTED.get_or_init(|| HostStore {
        layout: layout(),
        store: std::ptr::from_ref(store()),
    });
    std::ptr::from_ref(exported).cast()
}

/// Bind this copy of the crate (a plugin library's) to the host's store.
/// `false` when `host` is null or was built with another layout.
///
/// # Safety
///
/// `host` is null or a pointer from the host's [`export_host_store`].
#[doc(hidden)]
pub unsafe fn attach_exported(host: *const std::ffi::c_void) -> bool {
    // SAFETY: the caller's contract.
    let Some(host) = (unsafe { host.cast::<HostStore>().as_ref() }) else {
        return false;
    };
    if host.layout != layout() || host.store.is_null() {
        return false;
    }
    // SAFETY: the host's store lives for the process, and the layout matches.
    let _ = HOST_STORE.set(unsafe { &*host.store });
    true
}

/// Export `_plugin_attach_sync_status` from a plugin library.
/// `plugin_editor_api::export_plugin!` invokes it.
#[macro_export]
macro_rules! export_sync_status_attach {
    () => {
        /// Bind this library's copy of `engine_fs` to the host's sync store.
        ///
        /// # Safety
        ///
        /// `host` is the host's exported store, alive for the process.
        #[no_mangle]
        pub unsafe extern "C" fn _plugin_attach_sync_status(
            host: *const ::std::ffi::c_void,
        ) -> bool {
            // A panic must not unwind across the FFI boundary.
            ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                // SAFETY: the caller's contract.
                unsafe { $crate::sync_status::attach_exported(host) }
            }))
            .unwrap_or(false)
        }
    };
}

/// The engine's store, for a sync engine to hold.
pub fn store_handle() -> Arc<SyncStatusStore> {
    shared().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SyncStatusStore {
        let store = SyncStatusStore::default();
        store.begin(Path::new("/work/game"));
        store
    }

    #[test]
    fn nothing_has_a_status_outside_a_session() {
        let store = SyncStatusStore::default();
        store.set_state(Path::new("a.txt"), FileState::Cached);
        assert_eq!(store.file(Path::new("a.txt")), None);
        assert_eq!(store.folder(Path::new("")), None);
        assert_eq!(store.generation(), 0);
    }

    #[test]
    fn relative_and_absolute_paths_name_the_same_file() {
        let store = session();
        store.set_state(Path::new("assets\\a.mesh"), FileState::RemoteOnly);
        for path in [
            "assets/a.mesh",
            "./assets/a.mesh",
            "/work/game/assets/a.mesh",
        ] {
            assert_eq!(
                store.file(Path::new(path)).map(|f| f.state),
                Some(FileState::RemoteOnly),
                "{path}"
            );
        }
        assert_eq!(
            store.file(Path::new("/work/game-other/assets/a.mesh")),
            None
        );
    }

    #[test]
    fn folders_follow_their_files() {
        let store = session();
        store.set_states([
            (Path::new("a/b/one"), FileState::RemoteOnly),
            (Path::new("a/two"), FileState::Modified),
        ]);
        let all = store.folder(Path::new("")).unwrap();
        assert_eq!((all.files, all.remote_only, all.modified), (2, 1, 1));
        assert_eq!(store.folder(Path::new("a/b")).unwrap().files, 1);

        store.set_state(
            Path::new("a/b/one"),
            FileState::Syncing {
                direction: Direction::Download,
                done: 5,
                total: 20,
            },
        );
        let a = store.folder(Path::new("a")).unwrap();
        assert_eq!(
            (a.remote_only, a.syncing, a.done_bytes, a.total_bytes),
            (0, 1, 5, 20)
        );

        store.set_state(Path::new("a/b/one"), FileState::Cached);
        let a = store.folder(Path::new("a")).unwrap();
        assert_eq!((a.syncing, a.done_bytes, a.total_bytes), (0, 0, 0));

        store.remove(Path::new("a/b/one"));
        assert_eq!(store.folder(Path::new("a/b")), None);
        store.remove(Path::new("a/two"));
        assert_eq!(store.folder(Path::new("")), None);
    }

    #[test]
    fn editors_are_kept_when_the_state_changes() {
        let store = session();
        let path = Path::new("s.lua");
        let ana = FileEditor {
            participant: 1,
            name: "Ana".into(),
            color: 0x3e63dd,
        };
        store.set_editors(path, vec![ana.clone()]);
        assert_eq!(store.file(path), None, "an unknown file takes no editors");
        store.set_state(path, FileState::Cached);
        store.set_editors(path, vec![ana.clone()]);
        store.set_state(path, FileState::Modified);
        assert_eq!(store.file(path).unwrap().editors, vec![ana.clone()]);
        let root = store.folder(Path::new("")).unwrap();
        assert_eq!((root.being_edited, root.colors()), (1, &[0x3e63dd][..]));
        store.set_editors(path, Vec::new());
        assert!(store.folder(Path::new("")).unwrap().colors().is_empty());
    }

    #[test]
    fn a_listener_may_query_the_store_and_can_leave() {
        let store = Arc::new(session());
        let seen = Arc::new(AtomicU64::new(0));
        let (from, count) = (Arc::downgrade(&store), seen.clone());
        let id = store.subscribe(move || {
            let Some(store) = from.upgrade() else { return };
            let files = store.folder(Path::new("")).map_or(0, |f| f.files);
            count.store(files.into(), Ordering::Relaxed);
        });
        store.set_state(Path::new("a"), FileState::Cached);
        assert_eq!(seen.load(Ordering::Relaxed), 1);
        store.unsubscribe(id);
        store.set_state(Path::new("b"), FileState::Cached);
        assert_eq!(seen.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn view_only_refuses_edits_of_a_synced_copy_until_it_is_lifted() {
        let store = session();
        store.set_ready(true);
        let before = store.generation();
        store.set_view_only(true);
        assert!(!store.may_edit() && store.is_synced());
        assert!(store.generation() > before, "listeners are told");
        store.set_view_only(false);
        assert!(store.may_edit());

        store.set_view_only(true);
        store.begin(Path::new("/work/game"));
        assert!(!store.is_view_only(), "another session starts afresh");
        store.set_view_only(true);
        store.end();
        assert!(store.may_edit() && !store.is_view_only());

        store.begin_authority(Path::new("/work/game"));
        store.set_view_only(true);
        assert!(store.may_edit(), "the host is never view only");
    }

    #[test]
    fn the_generation_moves_only_on_a_change() {
        let store = session();
        store.set_state(Path::new("a"), FileState::Cached);
        let before = store.generation();
        store.set_state(Path::new("a"), FileState::Cached);
        store.remove(Path::new("missing"));
        assert_eq!(store.generation(), before);
        store.end();
        assert!(store.generation() > before);
        assert_eq!(store.file(Path::new("a")), None);
    }
}
