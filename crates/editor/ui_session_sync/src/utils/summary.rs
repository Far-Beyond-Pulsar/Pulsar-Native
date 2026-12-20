//! What a join does to this copy, in numbers, for the screen that asks how to
//! follow the host.

use engine_fs::sync_plan::{Action, SyncPlan};

use super::model::Count;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Local files the host's take the place of (bytes: the host's).
    pub replaced: Count,
    /// Local files removed (bytes: what is removed).
    pub removed: Count,
    /// Files that only arrive.
    pub added: Count,
    /// Unconfirmed saves sent to the host.
    pub sent: Count,
    /// Replaced then removed files: `(path, removed)`.
    pub overwritten: Vec<(String, bool)>,
}

impl Summary {
    pub fn of(plan: &SyncPlan) -> Self {
        let mut this = Self::default();
        let mut removed = Vec::new();
        for step in &plan.steps {
            let (count, bytes) = match step.action {
                Action::Download if step.mine.is_some() => {
                    this.overwritten.push((step.path.clone(), false));
                    (&mut this.replaced, step.bytes)
                }
                Action::Download => (&mut this.added, step.bytes),
                Action::DeleteLocal => {
                    removed.push((step.path.clone(), true));
                    (&mut this.removed, step.mine.map_or(0, |m| m.1))
                }
                Action::Upload | Action::DeleteRemote => (&mut this.sent, step.bytes),
                _ => continue,
            };
            count.files += 1;
            count.bytes += bytes;
        }
        this.overwritten.append(&mut removed);
        this
    }

    /// Files of this copy that are lost from the working tree.
    pub fn destructive(&self) -> usize {
        self.overwritten.len()
    }

    pub fn is_empty(&self) -> bool {
        self.replaced.files + self.removed.files + self.added.files + self.sent.files == 0
    }
}
