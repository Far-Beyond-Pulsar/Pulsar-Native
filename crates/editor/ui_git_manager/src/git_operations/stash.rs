//! Putting uncommitted changes aside and bringing them back. Entry points:
//! `stash_changes`, `restore_stash`, `drop_stash`.

use super::merge::has_tracked_changes;
use super::repository::open_repo;
use crate::auto_fetch::RemoteOperationGuard;
use crate::models::Stash;
use git2::{Oid, Repository, StashApplyOptions, StashFlags};
use std::path::Path;

/// The stashes, newest first (git keeps them in the reflog of `refs/stash`).
pub(super) fn load_stashes(repo: &Repository) -> Result<Vec<Stash>, git2::Error> {
    if repo.find_reference("refs/stash").is_err() {
        return Ok(Vec::new());
    }
    Ok(repo
        .reflog("refs/stash")?
        .iter()
        .map(|entry| Stash {
            id: entry.id_new().to_string(),
            message: entry
                .message()
                .ok()
                .flatten()
                .unwrap_or("Stash")
                .to_string(),
            timestamp: entry.committer().when().seconds(),
        })
        .collect())
}

/// Where the stash with this id sits now; positions move as stashes come and go.
fn position(repo: &mut Repository, id: &str) -> Result<usize, git2::Error> {
    let wanted = Oid::from_str(id)?;
    let mut found = None;
    repo.stash_foreach(|index, _, oid| {
        if *oid == wanted {
            found = Some(index);
        }
        found.is_none()
    })?;
    found.ok_or_else(|| git2::Error::from_str("That stash is gone"))
}

/// Put every uncommitted change, untracked files included, into a new stash
/// (blocking — run on background executor). An empty `message` takes git's.
pub fn stash_changes(repo_path: &Path, message: &str) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let mut repo = open_repo(repo_path)?;
    if repo.state() != git2::RepositoryState::Clean || repo.index()?.has_conflicts() {
        return Err(git2::Error::from_str(
            "Finish or abort the operation in progress first",
        ));
    }
    let signature = repo
        .signature()
        .or_else(|_| git2::Signature::now("Pulsar", "pulsar@local"))?;
    let message = Some(message.trim()).filter(|message| !message.is_empty());
    repo.stash_save2(&signature, message, Some(StashFlags::INCLUDE_UNTRACKED))?;
    Ok(())
}

/// Apply the stash at `index` and drop it only if it came back whole.
pub(super) fn apply_and_drop(repo: &mut Repository, index: usize) -> Result<(), git2::Error> {
    let mut options = StashApplyOptions::new();
    options.reinstantiate_index();
    repo.stash_apply(index, Some(&mut options))?;
    if repo.index()?.has_conflicts() {
        return Err(git2::Error::from_str(
            "The stash left conflicts. Settle them; the stash is kept.",
        ));
    }
    repo.stash_drop(index)
}

/// Bring a stash back and remove it from the list (blocking — run on
/// background executor). Nothing is lost when it fails: the stash stays.
pub fn restore_stash(repo_path: &Path, id: &str) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let mut repo = open_repo(repo_path)?;
    if repo.state() != git2::RepositoryState::Clean || has_tracked_changes(&repo)? {
        return Err(git2::Error::from_str(
            "Commit or stash your changes before restoring a stash",
        ));
    }
    let index = position(&mut repo, id)?;
    apply_and_drop(&mut repo, index)
}

/// Delete a stash and the changes in it (blocking — run on background
/// executor).
pub fn drop_stash(repo_path: &Path, id: &str) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let mut repo = open_repo(repo_path)?;
    let index = position(&mut repo, id)?;
    repo.stash_drop(index)
}

#[cfg(test)]
mod tests {
    use super::super::stage_file;
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn a_stash_takes_every_change_and_gives_it_back() {
        let dir = repository();
        let path = dir.path();
        write(path, "a.txt", b"edited\n");
        write(path, "staged.txt", b"staged\n");
        stage_file(path, "staged.txt").expect("stage");
        write(path, "new.txt", b"new\n");

        stash_changes(path, "my work").expect("stash");
        assert_eq!(read(path, "a.txt"), b"one\n");
        assert!(!path.join("new.txt").exists());
        assert!(!path.join("staged.txt").exists());
        let stashes = state(path).stashes;
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].message.ends_with("my work"));

        restore_stash(path, &stashes[0].id).expect("restore");
        assert_eq!(read(path, "a.txt"), b"edited\n");
        assert_eq!(read(path, "new.txt"), b"new\n");
        let after = state(path);
        assert_eq!(after.staged_files.len(), 1);
        assert!(after.stashes.is_empty());
    }

    #[test]
    fn nothing_to_stash_is_an_error() {
        let dir = repository();
        assert!(stash_changes(dir.path(), "").is_err());
        assert!(state(dir.path()).stashes.is_empty());
    }

    #[test]
    fn a_restore_over_changes_is_refused_and_keeps_both() {
        let dir = repository();
        let path = dir.path();
        write(path, "a.txt", b"stashed\n");
        stash_changes(path, "").expect("stash");
        let id = state(path).stashes[0].id.clone();
        write(path, "a.txt", b"later\n");

        assert!(restore_stash(path, &id).is_err());
        assert_eq!(read(path, "a.txt"), b"later\n");
        assert_eq!(state(path).stashes.len(), 1);
    }

    #[test]
    fn a_restore_onto_an_untracked_file_is_refused_and_keeps_both() {
        let dir = repository();
        let path = dir.path();
        write(path, "new.txt", b"stashed\n");
        stash_changes(path, "").expect("stash");
        let id = state(path).stashes[0].id.clone();
        write(path, "new.txt", b"later\n");

        assert!(restore_stash(path, &id).is_err());
        assert_eq!(read(path, "new.txt"), b"later\n");
        assert_eq!(state(path).stashes.len(), 1);
    }

    #[test]
    fn a_restore_that_conflicts_with_newer_commits_keeps_the_stash() {
        let dir = repository();
        let path = dir.path();
        write(path, "a.txt", b"stashed\n");
        stash_changes(path, "").expect("stash");
        let id = state(path).stashes[0].id.clone();
        commit(path, "a.txt", b"committed since\n");

        assert!(restore_stash(path, &id).is_err());
        assert_eq!(state(path).stashes.len(), 1);
    }

    #[test]
    fn dropping_a_stash_removes_only_that_one() {
        let dir = repository();
        let path = dir.path();
        for name in ["first", "second"] {
            write(path, "a.txt", name.as_bytes());
            stash_changes(path, name).expect("stash");
        }
        let older = state(path).stashes[1].id.clone();

        drop_stash(path, &older).expect("drop");
        let left = state(path).stashes;
        assert_eq!(left.len(), 1);
        assert!(left[0].message.ends_with("second"));
        assert!(drop_stash(path, &older).is_err());
    }
}
