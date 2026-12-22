//! What the join screen needs from the sync engine.

use std::sync::atomic::AtomicBool;

use engine_fs::sync_plan::{Choice, Side, SyncPlan};

use engine_fs::sync::SyncMode;

/// How far a sync is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncProgress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// The path being worked on.
    pub current: String,
}

impl SyncProgress {
    /// 0 to 1, by bytes, or by files when nothing has to move.
    pub fn fraction(&self) -> f32 {
        let (done, total) = if self.bytes_total > 0 {
            (self.bytes_done, self.bytes_total)
        } else {
            (self.files_done, self.files_total)
        };
        if total == 0 {
            0.0
        } else {
            (done as f64 / total as f64).min(1.0) as f32
        }
    }
}

/// How an accepted plan ended.
#[derive(Debug)]
pub enum Applied {
    /// Every file is in place and verified; the participant may edit.
    Done,
    /// Files changed while it ran, or a merge overlapped: review this plan.
    Replan(SyncPlan),
}

/// Who is joining what, as the screen names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionIdentity {
    pub project: String,
    pub host: String,
    /// This participant's name and colour (`0x00RRGGBB`).
    pub you: String,
    pub you_color: u32,
}

/// One join of a session. Every method may block except [`Self::leave`]; the
/// screen calls them from editor tasks, never on the UI thread.
///
/// Until [`Self::apply`] returns [`Applied::Done`] the implementation must keep
/// the participant unable to edit (the plan's section 4.2); the screen only
/// says so.
pub trait JoinBackend: Send + Sync + 'static {
    fn identity(&self) -> SessionIdentity;

    /// The mode chosen for this copy; `None` before the first choice.
    fn mode(&self) -> Option<SyncMode>;

    /// Keep the choice. A join waiting for it goes on; when this returns, the
    /// plan of the chosen mode is the one [`Self::plan`] gives.
    fn set_mode(&self, mode: SyncMode) -> Result<(), String>;

    /// Compare this copy with the authority's. Before a mode is chosen nothing
    /// is changed, and the plan is what the host winning would do.
    fn plan(&self) -> Result<SyncPlan, String>;

    /// One side of a file, for the diff; `None` when that side deleted it.
    fn read(&self, path: &str, side: Side) -> Result<Option<Vec<u8>>, String>;

    /// Carry out an accepted plan (no [`Action::Conflict`] is left in it).
    /// `choices` are what the person picked for its conflicts.
    /// In [`SyncMode::AuthorityLaw`] the host's copy of everything is taken
    /// and `choices` is empty.
    /// `progress` may be called as often as convenient. When `cancel` becomes
    /// true, stop, leaving every file whole, and return the plan now standing
    /// as [`Applied::Replan`].
    ///
    /// [`Action::Conflict`]: engine_fs::sync_plan::Action::Conflict
    fn apply(
        &self,
        plan: SyncPlan,
        choices: Vec<(String, Choice)>,
        progress: &dyn Fn(SyncProgress),
        cancel: &AtomicBool,
    ) -> Result<Applied, String>;

    /// The participant gave up: leave the session. Must not block.
    fn leave(&self);
}
