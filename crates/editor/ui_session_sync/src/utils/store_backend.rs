//! [`JoinBackend`] over the engine's status store
//! ([`engine_fs::sync_status`]): the sync engine publishes the phase, progress
//! and join plan there, and takes [`SyncCommand`]s.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_fs::sync::SyncMode;
use engine_fs::sync_plan::{Choice, Side, SyncPlan};

use engine_fs::sync_status::{SessionPhase, SyncCommand, SyncStatusStore};

use super::backend::{Applied, JoinBackend, SessionIdentity, SyncProgress};

/// How long a wait sleeps without a change, to notice a stop or a leave.
const TICK: Duration = Duration::from_millis(100);
/// How long the engine may stay waiting after an accept before it is stuck.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(30);
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an accept may seem ignored because of conflicts before the plan
/// goes back for review.
const CONFLICT_GRACE: Duration = Duration::from_secs(2);

pub struct StoreBackend {
    store: Arc<SyncStatusStore>,
    identity: SessionIdentity,
    /// This machine's copy of the project.
    root: PathBuf,
    leave: Box<dyn Fn() + Send + Sync>,
    left: AtomicBool,
}

/// A subscription to the store's changes, ended when dropped.
struct Changes<'a> {
    store: &'a SyncStatusStore,
    id: u64,
    changed: Receiver<()>,
}

impl<'a> Changes<'a> {
    fn of(store: &'a SyncStatusStore) -> Self {
        // One slot: a burst of changes wakes the waiter once.
        let (tx, changed) = sync_channel(1);
        let id = store.subscribe(move || {
            let _ = tx.try_send(());
        });
        Self { store, id, changed }
    }

    fn wait(&self) {
        let _ = self.changed.recv_timeout(TICK);
    }
}

impl Drop for Changes<'_> {
    fn drop(&mut self) {
        self.store.unsubscribe(self.id);
    }
}

impl StoreBackend {
    /// A join of the session on `store` (usually
    /// [`engine_fs::sync_status::store_handle`]). `leave` ends the session and
    /// must not block.
    pub fn new(
        store: Arc<SyncStatusStore>,
        identity: SessionIdentity,
        root: PathBuf,
        leave: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            store,
            identity,
            root,
            leave: Box::new(leave),
            left: AtomicBool::new(false),
        }
    }

    /// Why the session cannot go on, if it cannot. `joined` says whether this
    /// wait has seen it running: before the transport is up the store is idle,
    /// or holds the lock of an unconnected copy.
    fn ended(&self, phase: SessionPhase, joined: &mut bool) -> Option<String> {
        if self.left.load(Ordering::Acquire) {
            return Some("You left the session".to_owned());
        }
        if self.store.is_active() && !self.store.is_offline() {
            *joined = true;
        } else if !*joined {
            return None;
        }
        match phase {
            // A store just begun is also idle, until the replica says more.
            SessionPhase::Idle if !self.store.is_active() => Some("The session ended".to_owned()),
            SessionPhase::Disconnected => Some("The connection to the session was lost".to_owned()),
            SessionPhase::Failed => Some(self.store.progress().failures.first().map_or_else(
                || "The sync failed".to_owned(),
                |(path, why)| format!("{path}: {why}"),
            )),
            _ => None,
        }
    }

    fn synced(&self, phase: SessionPhase) -> bool {
        phase == SessionPhase::Ready && self.store.is_synced()
    }
}

impl JoinBackend for StoreBackend {
    fn identity(&self) -> SessionIdentity {
        self.identity.clone()
    }

    fn mode(&self) -> Option<SyncMode> {
        engine_fs::sync::mode(&self.root)
    }

    fn set_mode(&self, mode: SyncMode) -> Result<(), String> {
        let changes = Changes::of(&self.store);
        let now = self.store.progress();
        let held = now.phase == SessionPhase::AwaitingAccept
            && engine_fs::sync::mode(&self.root).is_none();
        engine_fs::sync::set_mode(&self.root, mode).map_err(|e| e.to_string())?;
        // A held join replans for merging; wait, so the old plan is not read.
        if held && mode == SyncMode::Merge {
            let sent = Instant::now();
            let mut joined = true;
            loop {
                let phase = self.store.progress();
                if let Some(error) = self.ended(phase.phase, &mut joined) {
                    return Err(error);
                }
                if phase.review != now.review || self.synced(phase.phase) {
                    break;
                }
                if sent.elapsed() > ACCEPT_TIMEOUT {
                    return Err("The sync engine did not take the choice".to_owned());
                }
                changes.wait();
            }
        }
        Ok(())
    }

    /// Waits for the engine to publish its plan.
    fn plan(&self) -> Result<SyncPlan, String> {
        let changes = Changes::of(&self.store);
        let mut joined = false;
        loop {
            let phase = self.store.progress().phase;
            if let Some(error) = self.ended(phase, &mut joined) {
                return Err(error);
            }
            if phase == SessionPhase::AwaitingAccept {
                if let Some(plan) = self.store.plan() {
                    return Ok(SyncPlan::clone(&plan));
                }
            }
            if self.synced(phase) {
                return Ok(SyncPlan::default());
            }
            changes.wait();
        }
    }

    fn read(&self, path: &str, side: Side) -> Result<Option<Vec<u8>>, String> {
        match side {
            Side::Mine => engine_fs::virtual_fs::read_file(&self.root.join(path))
                .map(Some)
                .map_err(|e| e.to_string()),
            Side::Theirs => self.store.read_theirs(path, PREVIEW_TIMEOUT),
        }
    }

    /// Returns [`Applied::Replan`] whenever the engine puts a new plan up for
    /// review: files changed before the accept ran, or the sync was stopped.
    fn apply(
        &self,
        plan: SyncPlan,
        choices: Vec<(String, Choice)>,
        progress: &dyn Fn(SyncProgress),
        cancel: &AtomicBool,
    ) -> Result<Applied, String> {
        if plan.steps.is_empty() && self.synced(self.store.progress().phase) {
            return Ok(Applied::Done);
        }
        let changes = Changes::of(&self.store);
        // Taken before the accept: a new plan may go up without any other
        // phase being seen.
        let review = self.store.progress().review;
        for (path, choice) in choices {
            self.store.send(SyncCommand::Choose {
                path: Some(path),
                choice,
            });
        }
        self.store.send(SyncCommand::Accept);
        let sent = Instant::now();
        let mut stopping = false;
        let mut joined = false;
        loop {
            let now = self.store.progress();
            if let Some(error) = self.ended(now.phase, &mut joined) {
                return Err(error);
            }
            if self.synced(now.phase) {
                return Ok(Applied::Done);
            }
            if now.phase == SessionPhase::AwaitingAccept {
                // A conflict leaves `review` as it was and the accept ignored.
                let ignored = now.conflicts > 0 && sent.elapsed() > CONFLICT_GRACE;
                if now.review != review || ignored {
                    if let Some(plan) = self.store.plan() {
                        return Ok(Applied::Replan(SyncPlan::clone(&plan)));
                    }
                }
                if sent.elapsed() > ACCEPT_TIMEOUT {
                    return Err("The sync engine did not take the plan".to_owned());
                }
            }
            if !stopping && cancel.load(Ordering::Acquire) {
                // Queued behind the accept, so it finds the join running.
                self.store.send(SyncCommand::Stop);
                stopping = true;
            }
            progress(SyncProgress {
                files_done: now.files_done.into(),
                files_total: now.files_total.into(),
                bytes_done: now.bytes_done,
                bytes_total: now.bytes_total,
                current: now.current,
            });
            changes.wait();
        }
    }

    fn leave(&self) {
        self.left.store(true, Ordering::Release);
        (self.leave)();
    }
}

#[cfg(test)]
mod tests;
