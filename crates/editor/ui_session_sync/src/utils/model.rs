//! The review's state: the plan, what the person chose for each conflict, and
//! totals kept up to date as they choose, so no frame walks the whole plan.

use std::collections::HashMap;

use engine_fs::sync_plan::{Action, Choice, ConflictKind, Recency, Step, SyncPlan};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    pub files: usize,
    pub bytes: u64,
}

impl Count {
    fn add(&mut self, bytes: u64, sign: i8) {
        if sign > 0 {
            self.files += 1;
            self.bytes += bytes;
        } else {
            self.files -= 1;
            self.bytes -= bytes;
        }
    }
}

/// What accepting would do, as chosen so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub download: Count,
    pub upload: Count,
    pub delete_local: Count,
    pub delete_remote: Count,
    pub merge: Count,
    pub keep_local: Count,
    pub unresolved: Count,
    /// Local files that are overwritten or deleted, so kept in the trash.
    pub replaced_here: Count,
}

impl Totals {
    fn count(&mut self, step: &Step, action: Action, sign: i8) {
        let bytes = bytes_of(step, action);
        let slot = match action {
            Action::Download => &mut self.download,
            Action::Upload => &mut self.upload,
            Action::DeleteLocal => &mut self.delete_local,
            Action::DeleteRemote => &mut self.delete_remote,
            Action::Merge => &mut self.merge,
            Action::KeepLocal => &mut self.keep_local,
            Action::Conflict(_) => &mut self.unresolved,
        };
        slot.add(bytes, sign);
        let replaces = matches!(
            action,
            Action::Download | Action::DeleteLocal | Action::Merge
        );
        if replaces && step.mine.is_some() {
            self.replaced_here.add(step.mine.map_or(0, |m| m.1), sign);
        }
    }
}

/// Bytes `action` moves.
fn bytes_of(step: &Step, action: Action) -> u64 {
    match action {
        Action::Download => step.theirs.map_or(0, |t| t.1),
        Action::Upload => step.mine.map_or(0, |m| m.1),
        _ => 0,
    }
}

pub struct JoinModel {
    plan: SyncPlan,
    /// By step index; only conflicts.
    choices: HashMap<usize, Choice>,
    conflicts: Vec<usize>,
    /// Every step, conflicts first, then the rest in path order.
    everything: Vec<usize>,
    totals: Totals,
    recency: Recency,
}

impl JoinModel {
    pub fn new(plan: SyncPlan) -> Self {
        let is_conflict = |s: &Step| matches!(s.action, Action::Conflict(_));
        let conflicts: Vec<usize> = (0..plan.steps.len())
            .filter(|&i| is_conflict(&plan.steps[i]))
            .collect();
        let mut everything = conflicts.clone();
        everything.extend((0..plan.steps.len()).filter(|&i| !is_conflict(&plan.steps[i])));
        let mut totals = Totals::default();
        for step in &plan.steps {
            totals.count(step, step.action, 1);
        }
        let recency = plan.recency();
        Self {
            plan,
            choices: HashMap::new(),
            conflicts,
            everything,
            totals,
            recency,
        }
    }

    pub fn step(&self, index: usize) -> &Step {
        &self.plan.steps[index]
    }

    pub fn len(&self) -> usize {
        self.plan.steps.len()
    }

    pub fn conflicts(&self) -> &[usize] {
        &self.conflicts
    }

    pub fn everything(&self) -> &[usize] {
        &self.everything
    }

    pub fn totals(&self) -> &Totals {
        &self.totals
    }

    pub fn recency(&self) -> Recency {
        self.recency
    }

    pub fn choice(&self, index: usize) -> Option<Choice> {
        self.choices.get(&index).copied()
    }

    /// What happens to a step as chosen so far.
    pub fn action(&self, index: usize) -> Action {
        let step = &self.plan.steps[index];
        self.choices
            .get(&index)
            .and_then(|&c| step.resolve(c))
            .unwrap_or(step.action)
    }

    pub fn can_accept(&self) -> bool {
        self.totals.unresolved.files == 0
    }

    /// Settle one conflict, or `None` to leave it open again. Returns `false`
    /// when the choice cannot apply (newer or older without two times).
    pub fn choose(&mut self, index: usize, choice: Option<Choice>) -> bool {
        let step = &self.plan.steps[index];
        if !matches!(step.action, Action::Conflict(_)) {
            return false;
        }
        if choice.is_some_and(|c| step.resolve(c).is_none()) {
            return false;
        }
        let before = self.action(index);
        match choice {
            Some(choice) => self.choices.insert(index, choice),
            None => self.choices.remove(&index),
        };
        let after = self.action(index);
        let step = &self.plan.steps[index];
        self.totals.count(step, before, -1);
        self.totals.count(step, after, 1);
        true
    }

    /// Apply `choice` to every conflict it can; returns how many are still open.
    pub fn choose_all(&mut self, choice: Choice) -> usize {
        for i in 0..self.conflicts.len() {
            self.choose(self.conflicts[i], Some(choice));
        }
        self.totals.unresolved.files
    }

    pub fn clear_choices(&mut self) {
        for i in 0..self.conflicts.len() {
            self.choose(self.conflicts[i], None);
        }
    }

    /// What was picked for each conflict, by path.
    pub fn choices(&self) -> Vec<(String, Choice)> {
        self.conflicts
            .iter()
            .filter_map(|&i| Some((self.plan.steps[i].path.clone(), self.choice(i)?)))
            .collect()
    }

    /// The plan to carry out; `None` while a conflict is open.
    pub fn accepted(&self) -> Option<SyncPlan> {
        if !self.can_accept() {
            return None;
        }
        let steps = (0..self.plan.steps.len())
            .map(|i| {
                let step = &self.plan.steps[i];
                let action = self.action(i);
                let bytes = bytes_of(step, action);
                Step {
                    action,
                    bytes,
                    ..step.clone()
                }
            })
            .collect();
        Some(SyncPlan { steps })
    }
}

/// What a step will do, in words.
pub fn action_label(action: Action) -> &'static str {
    match action {
        Action::Download => "Take host's",
        Action::Upload => "Send mine",
        Action::DeleteLocal => "Delete here",
        Action::DeleteRemote => "Delete on host",
        Action::Merge => "Merge lines",
        Action::KeepLocal => "Keep here, not sent",
        Action::Conflict(ConflictKind::BothChanged) => "Both changed it",
        Action::Conflict(ConflictKind::DeletedThere) => "You changed it, host deleted it",
        Action::Conflict(ConflictKind::DeletedHere) => "Host changed it, you deleted it",
        Action::Conflict(ConflictKind::Unrelated) => "Differs, no shared history",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_fs::sync_plan::{plan, Entry};

    fn files(list: &[(&str, u8, u64)]) -> Vec<Entry> {
        list.iter()
            .map(|&(path, v, modified)| Entry {
                path: path.into(),
                hash: [v; 32],
                size: u64::from(v) * 10,
                modified,
            })
            .collect()
    }

    fn model() -> JoinModel {
        let base = files(&[("a_down", 1, 0), ("both", 1, 0), ("gone", 1, 0)]);
        let there = files(&[("a_down", 2, 5), ("both", 3, 9)]);
        let here = files(&[("a_down", 1, 0), ("both", 4, 7), ("gone", 5, 6)]);
        JoinModel::new(plan(Some(&base), &there, &here, &()))
    }

    #[test]
    fn conflicts_come_first_and_block_accepting() {
        let m = model();
        assert_eq!(m.conflicts().len(), 2);
        assert_eq!(m.step(m.everything()[2]).path, "a_down");
        assert!(!m.can_accept());
        assert!(m.accepted().is_none());
        assert_eq!(
            m.totals().download,
            Count {
                files: 1,
                bytes: 20
            }
        );
        assert_eq!(m.totals().replaced_here.files, 1);
    }

    #[test]
    fn choices_move_the_totals_and_can_be_undone() {
        let mut m = model();
        let start = *m.totals();
        // "gone" was deleted on the session: newer cannot say.
        assert_eq!(m.choose_all(Choice::Newer), 1);
        assert_eq!(
            m.totals().download,
            Count {
                files: 2,
                bytes: 50
            }
        );
        assert!(!m.choose(m.conflicts()[1], Some(Choice::Older)));
        assert_eq!(m.choose_all(Choice::Mine), 0);
        assert_eq!(
            m.totals().upload,
            Count {
                files: 2,
                bytes: 90
            }
        );
        let accepted = m.accepted().unwrap();
        assert!(accepted.conflicts().next().is_none());
        assert_eq!(accepted.steps.iter().map(|s| s.bytes).sum::<u64>(), 110);
        m.clear_choices();
        assert_eq!(*m.totals(), start);
    }

    #[test]
    fn a_large_plan_is_counted_once_and_choices_are_incremental() {
        let n = 200_000u64;
        let list = |v: u8| -> Vec<Entry> {
            (0..n)
                .map(|i| Entry {
                    path: format!("{i:07}"),
                    hash: [v; 32],
                    size: 1,
                    modified: u64::from(v),
                })
                .collect()
        };
        let mut m = JoinModel::new(plan(Some(&list(1)), &list(2), &list(3), &()));
        let started = std::time::Instant::now();
        for i in 0..1_000 {
            assert!(m.choose(i, Some(Choice::Theirs)));
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(m.totals().download.files, 1_000);
        assert_eq!(m.totals().unresolved.files, n as usize - 1_000);
    }
}
