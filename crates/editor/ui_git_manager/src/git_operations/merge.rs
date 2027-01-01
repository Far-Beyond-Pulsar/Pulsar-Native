//! Merging a branch into the current one and settling its conflicts.
//! Entry points: `merge_branch`, `resolve_conflict`, `abort_merge`.

use super::repository::open_repo;
use crate::auto_fetch::RemoteOperationGuard;
use crate::models::Conflict;
use engine_fs::{FsProvider as _, LocalFsProvider};
use git2::{
    BranchType, Commit, IndexEntry, Repository, RepositoryState, StatusOptions,
    build::CheckoutBuilder,
};
use std::path::Path;

/// The stage bits of an index entry's flags; zero is a settled entry.
const STAGE_MASK: u16 = 0x3000;
/// The first bytes of a Git LFS pointer, which is text but stands for a binary.
const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/";

/// What a merge did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeOutcome {
    UpToDate,
    FastForwarded,
    Merged,
    /// The merge is left in progress with this many files to settle.
    Conflicts(usize),
}

/// One side of a conflicted file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    /// The branch that was checked out.
    Ours,
    /// The branch being merged in.
    Theirs,
}

/// The commit message of a merge of `branch` into `into`.
pub fn merge_message(branch: &str, into: &str) -> String {
    format!("Merge branch '{branch}' into {into}")
}

pub(super) fn has_tracked_changes(repo: &Repository) -> Result<bool, git2::Error> {
    let mut options = StatusOptions::new();
    options.include_untracked(false).include_ignored(false);
    Ok(!repo.statuses(Some(&mut options))?.is_empty())
}

/// Merge `branch` into the checked out branch (blocking — run on background
/// executor). Uncommitted changes to tracked files are refused, so that
/// [`abort_merge`] can always put everything back.
pub fn merge_branch(
    repo_path: &Path,
    branch: &str,
    kind: BranchType,
) -> Result<MergeOutcome, git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let repo = open_repo(repo_path)?;
    if repo.state() != RepositoryState::Clean {
        return Err(git2::Error::from_str(
            "Finish or abort the operation in progress first",
        ));
    }
    let head = repo.head()?;
    if !head.is_branch() {
        return Err(git2::Error::from_str("Switch to a branch before merging"));
    }
    if has_tracked_changes(&repo)? {
        return Err(git2::Error::from_str(
            "Commit or stash your changes before merging",
        ));
    }
    let into = head.shorthand()?.to_string();
    let their_reference = repo.find_branch(branch, kind)?.into_reference();
    let their_commit = their_reference.peel_to_commit()?;
    let annotated = repo.reference_to_annotated_commit(&their_reference)?;
    let (analysis, preference) = repo.merge_analysis(&[&annotated])?;

    if analysis.is_up_to_date() {
        return Ok(MergeOutcome::UpToDate);
    }
    if analysis.is_fast_forward() && !preference.is_no_fast_forward() {
        let mut checkout = CheckoutBuilder::new();
        checkout.safe();
        repo.checkout_tree(their_commit.as_object(), Some(&mut checkout))?;
        repo.head()?
            .set_target(their_commit.id(), &format!("merge {branch}: fast-forward"))?;
        return Ok(MergeOutcome::FastForwarded);
    }
    if preference.is_fastforward_only() {
        return Err(git2::Error::from_str(
            "This repository only allows fast-forward merges (merge.ff = only)",
        ));
    }

    // Asked for before anything is written, so a failure changes nothing.
    let signature = repo
        .signature()
        .or_else(|_| git2::Signature::now("Pulsar", "pulsar@local"))?;
    let mut checkout = CheckoutBuilder::new();
    checkout
        .safe()
        .allow_conflicts(true)
        .conflict_style_merge(true);
    if let Err(error) = repo.merge(&[&annotated], None, Some(&mut checkout)) {
        // A refused checkout wrote no file; drop the merge it had started.
        repo.cleanup_state()?;
        return Err(error);
    }

    let mut index = repo.index()?;
    if index.has_conflicts() {
        return Ok(MergeOutcome::Conflicts(index.conflicts()?.count()));
    }
    let tree = repo.find_tree(index.write_tree()?)?;
    let ours: Commit = repo.head()?.peel_to_commit()?;
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        &merge_message(branch, &into),
        &tree,
        &[&ours, &their_commit],
    )?;
    repo.cleanup_state()?;
    Ok(MergeOutcome::Merged)
}

fn entry_path(entry: &IndexEntry) -> String {
    String::from_utf8_lossy(&entry.path).into_owned()
}

fn is_binary(repo: &Repository, entry: &IndexEntry) -> bool {
    repo.find_blob(entry.id)
        .is_ok_and(|blob| blob.is_binary() || blob.content().starts_with(LFS_POINTER))
}

/// The files of the index that still have two versions.
pub(super) fn load_conflicts(repo: &Repository) -> Result<Vec<Conflict>, git2::Error> {
    let index = repo.index()?;
    if !index.has_conflicts() {
        return Ok(Vec::new());
    }
    let mut conflicts = Vec::new();
    for conflict in index.conflicts()? {
        let conflict = conflict?;
        let Some(path) = [&conflict.our, &conflict.their, &conflict.ancestor]
            .into_iter()
            .flatten()
            .next()
            .map(entry_path)
        else {
            continue;
        };
        conflicts.push(Conflict {
            path,
            binary: [&conflict.our, &conflict.their]
                .into_iter()
                .flatten()
                .any(|entry| is_binary(repo, entry)),
            in_ours: conflict.our.is_some(),
            in_theirs: conflict.their.is_some(),
        });
    }
    Ok(conflicts)
}

/// Whether a conflicted text file still holds the markers of the two sides.
pub fn has_conflict_markers(repo_path: &Path, file_path: &str) -> bool {
    let Ok(repo) = open_repo(repo_path) else {
        return false;
    };
    let Some(workdir) = repo.workdir() else {
        return false;
    };
    LocalFsProvider::new()
        .read_file(&workdir.join(file_path))
        .is_ok_and(|bytes| {
            bytes
                .split(|byte| *byte == b'\n')
                .any(|line| line.starts_with(b"<<<<<<< "))
        })
}

/// Settle a conflicted file with one side's version and stage it (blocking —
/// run on background executor). A side that deleted the file deletes it. Edits
/// made to the file since the conflict are overwritten.
pub fn resolve_conflict(
    repo_path: &Path,
    file_path: &str,
    side: ConflictSide,
) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let repo = open_repo(repo_path)?;
    let mut index = repo.index()?;
    let mut found = None;
    for conflict in index.conflicts()? {
        let conflict = conflict?;
        let matches = [&conflict.our, &conflict.their, &conflict.ancestor]
            .into_iter()
            .flatten()
            .any(|entry| entry.path == file_path.as_bytes());
        if matches {
            found = Some(conflict);
            break;
        }
    }
    let conflict =
        found.ok_or_else(|| git2::Error::from_str("That file is no longer conflicted"))?;
    let chosen = match side {
        ConflictSide::Ours => conflict.our,
        ConflictSide::Theirs => conflict.their,
    };

    index.conflict_remove(Path::new(file_path))?;
    match chosen {
        Some(mut entry) => {
            entry.flags &= !STAGE_MASK;
            index.add(&entry)?;
            let mut checkout = CheckoutBuilder::new();
            checkout
                .force()
                .disable_pathspec_match(true)
                .path(file_path)?;
            repo.checkout_index(Some(&mut index), Some(&mut checkout))?;
        }
        None => {
            let workdir = repo
                .workdir()
                .ok_or_else(|| git2::Error::from_str("The repository has no working tree"))?;
            let file = workdir.join(file_path);
            let disk = LocalFsProvider::new();
            if disk.exists(&file).unwrap_or(false) {
                disk.delete_path(&file)
                    .map_err(|error| git2::Error::from_str(&error.to_string()))?;
            }
        }
    }
    index.write()
}

/// Give up a merge (blocking — run on background executor): every file the
/// merge staged or left conflicted goes back to its committed version, so the
/// resolutions made so far are lost. Unstaged edits to other files stay.
pub fn abort_merge(repo_path: &Path) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let repo = open_repo(repo_path)?;
    if repo.state() != RepositoryState::Merge {
        return Err(git2::Error::from_str("No merge is in progress"));
    }
    let head = repo.head()?.peel_to_commit()?;
    let tree = head.tree()?;
    // What the other side has: only that can have been brought in.
    let theirs = repo
        .revparse_single("MERGE_HEAD")?
        .peel_to_commit()?
        .tree()?;
    let workdir = repo
        .workdir()
        .ok_or_else(|| git2::Error::from_str("The repository has no working tree"))?
        .to_path_buf();

    let mut touched = std::collections::BTreeSet::new();
    let mut index = repo.index()?;
    for conflict in load_conflicts(&repo)? {
        touched.insert(conflict.path);
    }
    let staged = repo.diff_tree_to_index(Some(&tree), Some(&index), None)?;
    for delta in staged.deltas() {
        for file in [delta.old_file(), delta.new_file()] {
            if let Some(path) = file.path().and_then(Path::to_str) {
                touched.insert(path.replace('\\', "/"));
            }
        }
    }
    drop(staged);

    let disk = LocalFsProvider::new();
    let mut checkout = CheckoutBuilder::new();
    checkout.force().disable_pathspec_match(true);
    let mut restore = false;
    for path in &touched {
        index.conflict_remove(Path::new(path)).ok();
        match tree.get_path(Path::new(path)) {
            Ok(entry) => {
                index.add(&IndexEntry {
                    ctime: git2::IndexTime::new(0, 0),
                    mtime: git2::IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode: entry.filemode() as u32,
                    uid: 0,
                    gid: 0,
                    file_size: 0,
                    id: entry.id(),
                    flags: 0,
                    flags_extended: 0,
                    path: path.as_bytes().to_vec(),
                })?;
                checkout.path(path.as_str())?;
                restore = true;
            }
            // Not in our commit: unstage it, and delete it only
            // if the merge brought it in. A file of the user's own, staged
            // while resolving, stays.
            Err(_) => {
                index.remove_path(Path::new(path))?;
                let file = workdir.join(path);
                if theirs.get_path(Path::new(path)).is_ok() && disk.exists(&file).unwrap_or(false) {
                    disk.delete_path(&file)
                        .map_err(|error| git2::Error::from_str(&error.to_string()))?;
                }
            }
        }
    }
    // A checkout with no path at all would restore the whole tree.
    if restore {
        repo.checkout_index(Some(&mut index), Some(&mut checkout))?;
    }
    index.write()?;
    repo.cleanup_state()
}

#[cfg(test)]
mod tests {
    use super::super::branch::create_branch_for_test;
    use super::super::test_support::*;
    use super::super::{
        commit_staged_changes, stage_all_files, stage_file, switch_branch, unstage_all_files,
    };
    use super::*;

    const OURS: &[u8] = b"\0ours";
    const THEIRS: &[u8] = b"\0theirs";

    /// `main` and `other` both changed `a.txt` and the binary `tex.bin`;
    /// `other` also added `new.txt`. `main` is checked out.
    fn diverged() -> tempfile::TempDir {
        let dir = repository();
        let path = dir.path();
        commit(path, "tex.bin", b"\0base");
        commit(path, "keep.txt", b"keep\n");
        create_branch_for_test(path, "other");
        commit(path, "a.txt", b"theirs\n");
        commit(path, "tex.bin", THEIRS);
        commit(path, "new.txt", b"new\n");
        switch_branch(path, "main").expect("switch");
        commit(path, "a.txt", b"ours\n");
        commit(path, "tex.bin", OURS);
        dir
    }

    fn merge(path: &Path) -> Result<MergeOutcome, git2::Error> {
        merge_branch(path, "other", BranchType::Local)
    }

    #[test]
    fn a_merge_without_conflicts_commits_both_parents() {
        let dir = repository();
        let path = dir.path();
        create_branch_for_test(path, "other");
        commit(path, "b.txt", b"b\n");
        switch_branch(path, "main").expect("switch");
        commit(path, "c.txt", b"c\n");

        assert_eq!(merge(path).expect("merge"), MergeOutcome::Merged);
        let repo = Repository::open(path).expect("open");
        assert_eq!(repo.state(), RepositoryState::Clean);
        let head = repo.head().expect("head").peel_to_commit().expect("commit");
        assert_eq!(head.parent_count(), 2);
        assert_eq!(read(path, "b.txt"), b"b\n");
        assert_eq!(merge(path).expect("again"), MergeOutcome::UpToDate);
    }

    #[test]
    fn a_branch_ahead_is_fast_forwarded() {
        let dir = repository();
        let path = dir.path();
        create_branch_for_test(path, "other");
        commit(path, "a.txt", b"two\n");
        switch_branch(path, "main").expect("switch");

        assert_eq!(merge(path).expect("merge"), MergeOutcome::FastForwarded);
        assert_eq!(read(path, "a.txt"), b"two\n");
        assert_eq!(state(path).current_branch, "main");
        assert!(state(path).staged_files.is_empty());
    }

    #[test]
    fn uncommitted_changes_refuse_the_merge_and_stay() {
        let dir = diverged();
        let path = dir.path();
        write(path, "keep.txt", b"edited\n");
        assert!(merge(path).is_err());
        assert_eq!(read(path, "keep.txt"), b"edited\n");
        assert_eq!(read(path, "a.txt"), b"ours\n");
        assert!(state(path).operation.is_none());
    }

    #[test]
    fn an_untracked_file_in_the_way_refuses_the_merge_and_stays() {
        let dir = diverged();
        let path = dir.path();
        write(path, "new.txt", b"mine\n");
        assert!(merge(path).is_err());
        assert_eq!(read(path, "new.txt"), b"mine\n");
        assert_eq!(read(path, "a.txt"), b"ours\n");
        assert!(state(path).operation.is_none());
    }

    #[test]
    fn conflicts_are_listed_and_each_side_can_be_taken() {
        let dir = diverged();
        let path = dir.path();
        assert_eq!(merge(path).expect("merge"), MergeOutcome::Conflicts(2));

        let conflicts = state(path).conflicts;
        let listed: Vec<_> = conflicts
            .iter()
            .map(|c| (c.path.as_str(), c.binary))
            .collect();
        assert_eq!(listed, [("a.txt", false), ("tex.bin", true)]);
        assert!(has_conflict_markers(path, "a.txt"));
        assert!(commit_staged_changes(path, "too early").is_err());
        assert!(switch_branch(path, "other").is_err());
        assert!(unstage_all_files(path).is_err());

        // Staging everything leaves the conflicts alone.
        stage_all_files(path).expect("stage all");
        assert_eq!(state(path).conflicts.len(), 2);

        resolve_conflict(path, "tex.bin", ConflictSide::Theirs).expect("theirs");
        resolve_conflict(path, "a.txt", ConflictSide::Ours).expect("ours");
        assert_eq!(read(path, "tex.bin"), THEIRS);
        assert_eq!(read(path, "a.txt"), b"ours\n");
        assert!(state(path).conflicts.is_empty());

        commit_staged_changes(path, "merged").expect("commit");
        assert!(state(path).operation.is_none());
        let repo = Repository::open(path).expect("open");
        let head = repo.head().expect("head").peel_to_commit().expect("commit");
        assert_eq!(head.parent_count(), 2);
    }

    #[test]
    fn taking_the_side_that_deleted_a_file_deletes_it() {
        let dir = repository();
        let path = dir.path();
        create_branch_for_test(path, "other");
        std::fs::remove_file(path.join("a.txt")).expect("delete");
        stage_file(path, "a.txt").expect("stage");
        commit_staged_changes(path, "delete").expect("commit");
        switch_branch(path, "main").expect("switch");
        commit(path, "a.txt", b"changed\n");

        assert_eq!(merge(path).expect("merge"), MergeOutcome::Conflicts(1));
        assert!(!state(path).conflicts[0].in_theirs);
        resolve_conflict(path, "a.txt", ConflictSide::Theirs).expect("theirs");
        assert!(!path.join("a.txt").exists());
        assert!(state(path).conflicts.is_empty());
    }

    #[test]
    fn abort_puts_the_merge_back_and_keeps_other_edits() {
        let dir = diverged();
        let path = dir.path();
        merge(path).expect("merge");
        write(path, "keep.txt", b"edited while merging\n");
        write(path, "untracked.txt", b"mine\n");

        abort_merge(path).expect("abort");

        assert_eq!(read(path, "a.txt"), b"ours\n");
        assert_eq!(read(path, "tex.bin"), OURS);
        assert!(!path.join("new.txt").exists());
        assert_eq!(read(path, "keep.txt"), b"edited while merging\n");
        assert_eq!(read(path, "untracked.txt"), b"mine\n");
        let after = state(path);
        assert!(after.operation.is_none());
        assert!(after.conflicts.is_empty());
        assert!(after.staged_files.is_empty());
    }

    #[test]
    fn abort_keeps_a_new_file_of_your_own_that_was_staged() {
        let dir = diverged();
        let path = dir.path();
        merge(path).expect("merge");
        write(path, "mine.txt", b"mine\n");
        stage_all_files(path).expect("stage all");

        abort_merge(path).expect("abort");

        assert_eq!(read(path, "mine.txt"), b"mine\n");
        assert!(!path.join("new.txt").exists());
    }
}
