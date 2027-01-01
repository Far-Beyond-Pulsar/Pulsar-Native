use parking_lot::RwLock;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::broadcast;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsEventSource {
    Local,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsChangeKind {
    Created,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEvent {
    pub path: PathBuf,
    pub kind: FsChangeKind,
    pub source: FsEventSource,
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// A number that grows with every change this process has heard of: its own
/// writes through [`virtual_fs`](crate::virtual_fs), a session peer's, and
/// what the watcher of an open project saw on disk. Something derived from a
/// whole project is current while the number it was derived at still stands,
/// which also covers changes made outside the editor (those are never sent to
/// [`subscribe`]rs; wait for them with [`subscribe_disk_changes`]).
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub(crate) fn note_change() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

static DISK_CHANGES: OnceLock<broadcast::Sender<()>> = OnceLock::new();

fn disk_changes() -> &'static broadcast::Sender<()> {
    DISK_CHANGES.get_or_init(|| broadcast::channel(1).0)
}

/// Wakes after the watcher of an open project saw files change on disk,
/// whoever changed them. It does not say which: a receiver that lagged behind
/// missed nothing it could use.
pub fn subscribe_disk_changes() -> broadcast::Receiver<()> {
    disk_changes().subscribe()
}

/// A change the watcher saw on disk.
pub(crate) fn note_disk_change() {
    note_change();
    let _ = disk_changes().send(());
}

static EVENT_BUS: OnceLock<Arc<RwLock<broadcast::Sender<FsEvent>>>> = OnceLock::new();

fn bus() -> Arc<RwLock<broadcast::Sender<FsEvent>>> {
    EVENT_BUS
        .get_or_init(|| {
            let (tx, _) = broadcast::channel(256);
            Arc::new(RwLock::new(tx))
        })
        .clone()
}

pub fn subscribe() -> broadcast::Receiver<FsEvent> {
    bus().read().subscribe()
}

pub fn emit(path: impl Into<PathBuf>, kind: FsChangeKind) {
    emit_with_source(path, kind, FsEventSource::Local);
}

pub fn emit_remote(path: impl Into<PathBuf>, kind: FsChangeKind) {
    emit_with_source(path, kind, FsEventSource::Remote);
}

pub fn emit_with_source(path: impl Into<PathBuf>, kind: FsChangeKind, source: FsEventSource) {
    let path = path.into();
    crate::file_index::update_open_project_file_indexes(&path, &kind, &source);
    note_change();
    let _ = bus().read().send(FsEvent { path, kind, source });
}

/// Publish the conventional delete/create notifications for a move while
/// preserving indexed rows and stable IDs for local projects.
pub fn emit_move(from: impl Into<PathBuf>, to: impl Into<PathBuf>, source: FsEventSource) {
    let from = from.into();
    let to = to.into();
    crate::file_index::move_open_project_file_indexes(&from, &to, &source);
    note_change();
    let bus = bus();
    let sender = bus.read();
    let _ = sender.send(FsEvent {
        path: from,
        kind: FsChangeKind::Deleted,
        source: source.clone(),
    });
    let _ = sender.send(FsEvent {
        path: to,
        kind: FsChangeKind::Created,
        source,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_on_disk_wakes_and_moves_the_generation_on() {
        let mut changes = subscribe_disk_changes();
        let before = generation();
        note_disk_change();
        assert!(generation() > before);
        assert!(!matches!(
            changes.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn every_reported_change_moves_the_generation_on() {
        let before = generation();
        emit("generation-test/a", FsChangeKind::Modified);
        let written = generation();
        assert!(written > before);
        emit_move(
            "generation-test/a",
            "generation-test/b",
            FsEventSource::Local,
        );
        assert!(generation() > written);
    }
}
