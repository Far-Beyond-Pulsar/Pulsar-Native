//! What joining a session does to each differing file: a three-way comparison
//! of the last synced state (the base), the authority's files and the local
//! ones.
//!
//! Everything that loses no work is decided here; what is left
//! ([`Action::Conflict`]) is all a person is asked about. The plan lists only
//! differing files, so identical projects give an empty one. Cost is one pass
//! over the three sorted lists: nothing is allocated for a file that matches.

use std::cmp::Ordering;

/// A content hash (SHA-256 of the bytes).
pub type Hash = [u8; 32];

/// One file of a manifest. Manifests are sorted by `path`, without duplicates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub hash: Hash,
    pub size: u64,
    /// When it was last written, unix milliseconds on the authority's clock
    /// (the session corrects a guest's times by the clock offset).
    pub modified: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Take the authority's file.
    Download,
    /// Send the local file to the authority.
    Upload,
    /// The authority deleted a file unchanged here.
    DeleteLocal,
    /// It was deleted here and unchanged on the authority.
    DeleteRemote,
    /// Text changed on both sides: merge the lines. A merge that overlaps
    /// becomes a conflict.
    Merge,
    /// Only here, with no history to say why: left alone and not sent.
    KeepLocal,
    Conflict(ConflictKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both changed a file that cannot be merged.
    BothChanged,
    /// Changed here, deleted on the authority.
    DeletedThere,
    /// Changed on the authority, deleted here.
    DeletedHere,
    /// Differs, and nothing says which side is newer.
    Unrelated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub path: String,
    pub action: Action,
    /// Bytes to move (the file being downloaded or uploaded).
    pub bytes: u64,
    /// The authority's file: its modification time and size. `None`: deleted there.
    pub theirs: Option<(u64, u64)>,
    /// The local file, likewise.
    pub mine: Option<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Mine,
    Theirs,
}

/// How to settle a conflict, for one file or for all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Newer,
    Older,
    Mine,
    Theirs,
}

impl Step {
    /// Which side wrote last. `None` when one side deleted the file (a
    /// deletion has no time) or both say the same instant.
    pub fn newer(&self) -> Option<Side> {
        match (self.mine?.0, self.theirs?.0) {
            (mine, theirs) if mine > theirs => Some(Side::Mine),
            (mine, theirs) if theirs > mine => Some(Side::Theirs),
            _ => None,
        }
    }

    /// What `choice` does to this conflict; `None` when it cannot say (newer
    /// or older without two times), so the person has to pick a side.
    pub fn resolve(&self, choice: Choice) -> Option<Action> {
        let side = match choice {
            Choice::Mine => Side::Mine,
            Choice::Theirs => Side::Theirs,
            Choice::Newer => self.newer()?,
            Choice::Older => match self.newer()? {
                Side::Mine => Side::Theirs,
                Side::Theirs => Side::Mine,
            },
        };
        Some(match side {
            Side::Mine if self.mine.is_some() => Action::Upload,
            Side::Mine => Action::DeleteRemote,
            Side::Theirs if self.theirs.is_some() => Action::Download,
            Side::Theirs => Action::DeleteLocal,
        })
    }
}

/// Which side has the more recent work, over the conflicts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recency {
    pub mine_newer: u32,
    pub theirs_newer: u32,
    /// Conflicts times cannot order (a deletion, or the same instant).
    pub undated: u32,
    /// The latest modification time among the conflicting files, per side.
    pub mine_latest: Option<u64>,
    pub theirs_latest: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct SyncPlan {
    /// Sorted by path.
    pub steps: Vec<Step>,
}

impl SyncPlan {
    /// What a person has to decide.
    pub fn conflicts(&self) -> impl Iterator<Item = &Step> {
        self.steps
            .iter()
            .filter(|s| matches!(s.action, Action::Conflict(_)))
    }

    pub fn recency(&self) -> Recency {
        let mut r = Recency::default();
        for step in self.conflicts() {
            match step.newer() {
                Some(Side::Mine) => r.mine_newer += 1,
                Some(Side::Theirs) => r.theirs_newer += 1,
                None => r.undated += 1,
            }
            r.mine_latest = r.mine_latest.max(step.mine.map(|m| m.0));
            r.theirs_latest = r.theirs_latest.max(step.theirs.map(|t| t.0));
        }
        r
    }

    /// Settle every conflict `choice` can; returns how many are left. The
    /// sizes to move follow the new actions.
    pub fn resolve_all(&mut self, choice: Choice) -> usize {
        let mut left = 0;
        for step in &mut self.steps {
            if !matches!(step.action, Action::Conflict(_)) {
                continue;
            }
            match step.resolve(choice) {
                Some(action) => {
                    step.action = action;
                    step.bytes = match action {
                        Action::Download => step.theirs.map_or(0, |t| t.1),
                        Action::Upload => step.mine.map_or(0, |m| m.1),
                        _ => 0,
                    };
                }
                None => left += 1,
            }
        }
        left
    }

    pub fn download_bytes(&self) -> u64 {
        self.steps
            .iter()
            .filter(|s| s.action == Action::Download)
            .map(|s| s.bytes)
            .sum()
    }
}

/// What the planner may ask about a differing file.
pub trait History {
    /// Whether `hash` is an earlier version of `path` (from version control),
    /// so a side holding it is only behind.
    fn is_older(&self, _path: &str, _hash: &Hash) -> bool {
        false
    }
    /// Whether the two sides' changes to `path` can be merged line by line.
    fn is_text(&self, _path: &str) -> bool {
        false
    }
}

/// No history and nothing mergeable.
impl History for () {}

/// Plan the join. `base` is what both sides held at the last sync, or `None`
/// on a first join.
pub fn plan(
    base: Option<&[Entry]>,
    authority: &[Entry],
    local: &[Entry],
    history: &dyn History,
) -> SyncPlan {
    let mut steps = Vec::new();
    let has_base = base.is_some();
    let base = base.unwrap_or(&[]);
    let (mut b, mut a, mut l) = (0, 0, 0);
    loop {
        let heads = [base.get(b), authority.get(a), local.get(l)];
        let Some(path) = heads.iter().flatten().map(|e| e.path.as_str()).min() else {
            break;
        };
        let take = |list: &'_ [Entry], at: &mut usize| match list.get(*at) {
            Some(e) if e.path.as_str().cmp(path) == Ordering::Equal => {
                *at += 1;
                true
            }
            _ => false,
        };
        let in_base = take(base, &mut b).then(|| &base[b - 1]);
        let there = take(authority, &mut a).then(|| &authority[a - 1]);
        let here = take(local, &mut l).then(|| &local[l - 1]);

        let hash = |e: Option<&Entry>| e.map(|e| e.hash);
        if hash(there) == hash(here) {
            continue;
        }
        let action = if has_base {
            decide(in_base, there, here, history, path)
        } else {
            decide_unrelated(there, here, history, path)
        };
        let bytes = match action {
            Action::Download => there.map_or(0, |e| e.size),
            Action::Upload => here.map_or(0, |e| e.size),
            _ => 0,
        };
        let meta = |e: Option<&Entry>| e.map(|e| (e.modified, e.size));
        steps.push(Step {
            path: path.to_owned(),
            action,
            bytes,
            theirs: meta(there),
            mine: meta(here),
        });
    }
    SyncPlan { steps }
}

/// The sides differ and there is a base.
fn decide(
    base: Option<&Entry>,
    there: Option<&Entry>,
    here: Option<&Entry>,
    history: &dyn History,
    path: &str,
) -> Action {
    let hash = |e: Option<&Entry>| e.map(|e| e.hash);
    if hash(here) == hash(base) {
        return if there.is_some() {
            Action::Download
        } else {
            Action::DeleteLocal
        };
    }
    if hash(there) == hash(base) {
        return if here.is_some() {
            Action::Upload
        } else {
            Action::DeleteRemote
        };
    }
    match (there, here) {
        (Some(_), Some(_)) if history.is_text(path) => Action::Merge,
        (Some(_), Some(_)) => Action::Conflict(ConflictKind::BothChanged),
        (None, _) => Action::Conflict(ConflictKind::DeletedThere),
        (_, None) => Action::Conflict(ConflictKind::DeletedHere),
    }
}

/// The sides differ on a first join.
fn decide_unrelated(
    there: Option<&Entry>,
    here: Option<&Entry>,
    history: &dyn History,
    path: &str,
) -> Action {
    match (there, here) {
        (Some(_), None) => Action::Download,
        (None, _) => Action::KeepLocal,
        (Some(there), Some(here)) => {
            if history.is_older(path, &here.hash) {
                Action::Download
            } else if history.is_older(path, &there.hash) {
                Action::Upload
            } else {
                Action::Conflict(ConflictKind::Unrelated)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, u8)]) -> Vec<Entry> {
        list.iter()
            .map(|&(path, v)| Entry {
                path: path.into(),
                hash: [v; 32],
                size: u64::from(v),
                modified: u64::from(v),
            })
            .collect()
    }

    fn actions(plan: &SyncPlan) -> Vec<(&str, Action)> {
        plan.steps
            .iter()
            .map(|s| (s.path.as_str(), s.action))
            .collect()
    }

    struct Git;
    impl History for Git {
        fn is_older(&self, _: &str, hash: &Hash) -> bool {
            hash[0] == 1
        }
        fn is_text(&self, path: &str) -> bool {
            path.ends_with(".rs")
        }
    }

    #[test]
    fn a_change_on_one_side_resolves_itself() {
        let base = files(&[("a", 1), ("b", 1), ("c", 1), ("d", 1), ("e", 1)]);
        let authority = files(&[("a", 2), ("b", 1), ("d", 1), ("e", 1), ("new", 3)]);
        let local = files(&[("a", 1), ("b", 2), ("c", 1), ("e", 1)]);
        let plan = plan(Some(&base), &authority, &local, &());
        assert_eq!(
            actions(&plan),
            [
                ("a", Action::Download),
                ("b", Action::Upload),
                ("c", Action::DeleteLocal),
                ("d", Action::DeleteRemote),
                ("new", Action::Download),
            ]
        );
        assert_eq!(plan.conflicts().count(), 0);
        assert_eq!(plan.download_bytes(), 5);
    }

    #[test]
    fn only_overlapping_changes_are_conflicts() {
        let base = files(&[
            ("bin", 1),
            ("gone_here", 1),
            ("gone_there", 1),
            ("m.rs", 1),
            ("same", 1),
        ]);
        let authority = files(&[("bin", 2), ("gone_here", 2), ("m.rs", 2), ("same", 4)]);
        let local = files(&[("bin", 3), ("gone_there", 3), ("m.rs", 3), ("same", 4)]);
        let plan = plan(Some(&base), &authority, &local, &Git);
        assert_eq!(
            actions(&plan),
            [
                ("bin", Action::Conflict(ConflictKind::BothChanged)),
                ("gone_here", Action::Conflict(ConflictKind::DeletedHere)),
                ("gone_there", Action::Conflict(ConflictKind::DeletedThere)),
                ("m.rs", Action::Merge),
            ]
        );
    }

    #[test]
    fn a_first_join_uses_history_and_never_deletes() {
        let authority = files(&[("behind", 5), ("only_there", 2), ("unrelated", 2)]);
        let local = files(&[("behind", 1), ("only_here", 2), ("unrelated", 3)]);
        let plan = plan(None, &authority, &local, &Git);
        assert_eq!(
            actions(&plan),
            [
                ("behind", Action::Download),
                ("only_here", Action::KeepLocal),
                ("only_there", Action::Download),
                ("unrelated", Action::Conflict(ConflictKind::Unrelated)),
            ]
        );
    }

    #[test]
    fn conflicts_are_settled_by_time_or_by_side() {
        // The test files' time is their version number.
        let base = files(&[("gone", 1), ("theirs_newer", 1), ("mine_newer", 1)]);
        let authority = files(&[("mine_newer", 2), ("theirs_newer", 9)]);
        let local = files(&[("gone", 4), ("mine_newer", 5), ("theirs_newer", 3)]);
        let plan_ = plan(Some(&base), &authority, &local, &());
        assert_eq!(
            plan_.recency(),
            Recency {
                mine_newer: 1,
                theirs_newer: 1,
                undated: 1,
                mine_latest: Some(5),
                theirs_latest: Some(9)
            }
        );
        let settled = |choice| {
            let mut p = plan_.clone();
            let left = p.resolve_all(choice);
            (p.steps.iter().map(|s| s.action).collect::<Vec<_>>(), left)
        };
        let deleted = Action::Conflict(ConflictKind::DeletedThere);
        assert_eq!(
            settled(Choice::Newer),
            (vec![deleted, Action::Upload, Action::Download], 1)
        );
        assert_eq!(
            settled(Choice::Older),
            (vec![deleted, Action::Download, Action::Upload], 1)
        );
        assert_eq!(
            settled(Choice::Mine),
            (vec![Action::Upload, Action::Upload, Action::Upload], 0)
        );
        assert_eq!(
            settled(Choice::Theirs),
            (
                vec![Action::DeleteLocal, Action::Download, Action::Download],
                0
            )
        );
    }

    #[test]
    fn a_million_matching_files_give_an_empty_plan() {
        let list: Vec<Entry> = (0..1_000_000u32)
            .map(|i| Entry {
                path: format!("assets/{i:07}"),
                hash: [7; 32],
                size: 1,
                modified: 1,
            })
            .collect();
        let started = std::time::Instant::now();
        assert!(plan(Some(&list), &list, &list, &()).steps.is_empty());
        println!("planned 1,000,000 files in {:?}", started.elapsed());
    }
}
