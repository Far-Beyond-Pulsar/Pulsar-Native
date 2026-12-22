//! How a participant's copy is brought up to date, and the lock on a copy of
//! a multi-user project that is not connected. Both are kept in the copy's
//! `.pulsar/sync/` folder and never shared.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::providers::local::LocalFsProvider;
use crate::providers::FsProvider;
use crate::sync_plan::{Action, SyncPlan};
use crate::sync_status::{store, SyncStatusStore};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// On every connection the authority's files replace whatever differs and
    /// local files it does not have are removed, without asking. Saves not yet
    /// confirmed are sent first.
    #[default]
    AuthorityLaw,
    /// The join plan is reviewed and conflicts are asked about.
    Merge,
}

fn file(root: &Path, name: &str) -> PathBuf {
    root.join(".pulsar/sync").join(name)
}

fn read_byte(root: &Path, name: &str) -> Option<u8> {
    LocalFsProvider::new()
        .read_file(&file(root, name))
        .ok()?
        .first()
        .copied()
}

/// The mode chosen for this copy; `None` before anyone chose. A join then
/// changes nothing and waits, its plan showing what
/// [`SyncMode::AuthorityLaw`] would do ([`Preview`]).
pub fn mode(root: &Path) -> Option<SyncMode> {
    read_byte(root, "mode").map(|b| {
        if b == 1 {
            SyncMode::Merge
        } else {
            SyncMode::AuthorityLaw
        }
    })
}

/// Choose the mode; it applies from the next connection.
pub fn set_mode(root: &Path, mode: SyncMode) -> Result<()> {
    LocalFsProvider::new()
        .write_file_atomically(&file(root, "mode"), &[u8::from(mode == SyncMode::Merge)])
}

/// Whether `root` is a participant's copy of a multi-user project, which may
/// be edited only while connected.
pub fn is_participant_copy(root: &Path) -> bool {
    read_byte(root, "participant").is_some()
}

pub(crate) fn mark_participant(root: &Path, participant: bool) -> Result<()> {
    let fs = LocalFsProvider::new();
    if participant {
        fs.write_file_atomically(&file(root, "participant"), &[1])
    } else if is_participant_copy(root) {
        fs.remove_quietly(&file(root, "participant"))
    } else {
        Ok(())
    }
}

/// Make this copy an ordinary project again: it can be edited offline. A
/// person's deliberate choice, for Project Settings.
pub fn forget_participation(root: &Path) -> Result<()> {
    mark_participant(root, false)?;
    if store().is_offline() {
        store().end();
    }
    Ok(())
}

/// A project was opened: lock it if it is a participant's copy and no session
/// is running.
pub fn open_project(root: &Path) {
    apply_lock(store(), root);
}

pub(crate) fn apply_lock(store: &SyncStatusStore, root: &Path) {
    if store.is_active() && !store.is_offline() {
        return;
    }
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    if is_participant_copy(&root) {
        store.lock_offline(&root);
    } else if store.is_offline() {
        store.end();
    }
}

/// What carrying a join plan out would do to this copy, for the first-connect
/// screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// Local files the authority's take the place of.
    pub replaced: Vec<String>,
    /// Local files removed.
    pub removed: Vec<String>,
    /// Files that only arrive.
    pub added: Vec<String>,
    /// Unconfirmed saves sent to the authority.
    pub sent: Vec<String>,
}

impl Preview {
    pub fn of(plan: &SyncPlan) -> Self {
        let mut preview = Self::default();
        for step in &plan.steps {
            let list = match step.action {
                Action::Download if step.mine.is_some() => &mut preview.replaced,
                Action::Download => &mut preview.added,
                Action::DeleteLocal => &mut preview.removed,
                Action::Upload | Action::DeleteRemote => &mut preview.sent,
                _ => continue,
            };
            list.push(step.path.clone());
        }
        preview
    }
}
