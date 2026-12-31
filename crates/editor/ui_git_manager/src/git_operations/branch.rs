//! Switching and deleting branches. Entry points: `switch_branch`,
//! `delete_branch`.

use super::repository::open_repo;
use super::stash::apply_and_drop;
use crate::auto_fetch::RemoteOperationGuard;
use git2::{BranchType, Oid, StatusOptions};
use std::path::Path;

/// Switch to a different branch, carrying uncommitted changes via auto-stash (blocking — run on background executor)
pub fn switch_branch(repo_path: &Path, branch_name: &str) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let mut repo = open_repo(repo_path)?;
    // Moving HEAD under a merge would commit it onto the wrong branch.
    if repo.state() != git2::RepositoryState::Clean {
        return Err(git2::Error::from_str(
            "Finish or abort the operation in progress first",
        ));
    }

    // Auto-stash any dirty working tree so we can carry changes across branches
    let has_changes = {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true);
        repo.statuses(Some(&mut opts))?.iter().any(|s| {
            s.status().intersects(
                git2::Status::INDEX_NEW
                    | git2::Status::INDEX_MODIFIED
                    | git2::Status::INDEX_DELETED
                    | git2::Status::WT_MODIFIED
                    | git2::Status::WT_DELETED
                    | git2::Status::WT_NEW,
            )
        })
    };

    let stashed = if has_changes {
        let sig = repo
            .signature()
            .or_else(|_| git2::Signature::now("Pulsar", "pulsar@local"))?;
        repo.stash_save(
            &sig,
            "pulsar: auto-stash before branch switch",
            Some(git2::StashFlags::INCLUDE_UNTRACKED),
        )
        .is_ok()
    } else {
        false
    };

    // Resolve branch ref — handles both local names and remote tracking names.
    // We drop object + reference BEFORE stash_pop to release the immutable borrow on repo.
    // Checking out a remote branch ("origin/feature") lands on a local branch
    // that tracks it instead of a detached HEAD.
    let local_target: Option<String> = match repo.find_branch(branch_name, BranchType::Remote) {
        Ok(remote_branch) => {
            let short = branch_name
                .split_once('/')
                .map(|(_, rest)| rest.to_string())
                .unwrap_or_else(|| branch_name.to_string());
            if repo.find_branch(&short, BranchType::Local).is_err() {
                let commit = remote_branch.get().peel_to_commit()?;
                let mut local = repo.branch(&short, &commit, false)?;
                let _ = local.set_upstream(Some(branch_name));
            }
            Some(short)
        }
        Err(_) => None,
    };
    let branch_name = local_target.as_deref().unwrap_or(branch_name);
    {
        let (object, reference) = repo.revparse_ext(branch_name)?;
        let mut checkout = git2::build::CheckoutBuilder::default();
        checkout.safe();
        repo.checkout_tree(&object, Some(&mut checkout))?;
        match reference {
            Some(gref) => repo.set_head(gref.name().unwrap_or(branch_name))?,
            None => repo.set_head_detached(object.id())?,
        }
    } // object + reference dropped here — immutable borrow released

    // Re-apply stashed changes on the new branch
    if stashed && apply_and_drop(&mut repo, 0).is_err() {
        return Err(git2::Error::from_str(
            "the branch changed, but your changes did not all come back. They are kept in the stash list.",
        ));
    }

    Ok(())
}

/// What deleting a local branch would lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchLoss {
    pub tip: Oid,
    /// Commits no other branch, remote branch or tag holds.
    pub unique_commits: usize,
}

/// What [`delete_branch`] would lose for the local branch `name`.
pub fn branch_loss(repo_path: &Path, name: &str) -> Result<BranchLoss, git2::Error> {
    let repo = open_repo(repo_path)?;
    let branch = repo.find_branch(name, BranchType::Local)?;
    let tip = branch.get().peel_to_commit()?.id();
    let own = branch.get().name()?.to_string();

    let mut walk = repo.revwalk()?;
    walk.push(tip)?;
    for reference in repo.references()? {
        let reference = reference?;
        let Ok(other) = reference.name() else {
            continue;
        };
        // A stash can be dropped later, so it keeps nothing safe.
        if other == own || other == "refs/stash" {
            continue;
        }
        if let Ok(commit) = reference.peel_to_commit() {
            walk.hide(commit.id())?;
        }
    }
    // A detached HEAD holds its commits too.
    if repo.head_detached()? {
        walk.hide(repo.head()?.peel_to_commit()?.id())?;
    }
    let mut unique_commits = 0;
    for oid in walk {
        oid?;
        unique_commits += 1;
    }
    Ok(BranchLoss {
        tip,
        unique_commits,
    })
}

/// Delete the local branch `name`, which must still be at `tip`, the commit
/// the user was told about (blocking — run on background executor).
pub fn delete_branch(repo_path: &Path, name: &str, tip: Oid) -> Result<(), git2::Error> {
    let _guard = RemoteOperationGuard::acquire(repo_path)?;
    let repo = open_repo(repo_path)?;
    let mut branch = repo.find_branch(name, BranchType::Local)?;
    if branch.is_head() {
        return Err(git2::Error::from_str(
            "Switch to another branch before deleting this one",
        ));
    }
    if branch.get().peel_to_commit()?.id() != tip {
        return Err(git2::Error::from_str(
            "The branch moved since you were asked; try again",
        ));
    }
    branch.delete()
}

/// Create `name` at HEAD and switch to it.
#[cfg(test)]
pub(super) fn create_branch_for_test(repo_path: &Path, name: &str) {
    crate::history::create_branch(repo_path, name).expect("create branch");
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn deleting_a_branch_counts_the_commits_only_it_has() {
        let dir = repository();
        let path = dir.path();
        create_branch_for_test(path, "other");
        assert!(
            delete_branch(path, "other", branch_loss(path, "other").expect("loss").tip).is_err()
        );
        commit(path, "b.txt", b"b\n");
        commit(path, "c.txt", b"c\n");
        switch_branch(path, "main").expect("switch");

        let loss = branch_loss(path, "other").expect("loss");
        assert_eq!(loss.unique_commits, 2);
        create_branch_for_test(path, "copy");
        switch_branch(path, "main").expect("switch");
        assert_eq!(branch_loss(path, "copy").expect("loss").unique_commits, 0);

        delete_branch(path, "other", loss.tip).expect("delete");
        assert!(state(path).branches.iter().all(|b| b.name != "other"));
    }

    #[test]
    fn a_branch_that_moved_is_not_deleted() {
        let dir = repository();
        let path = dir.path();
        create_branch_for_test(path, "other");
        switch_branch(path, "main").expect("switch");
        let told = branch_loss(path, "other").expect("loss").tip;
        switch_branch(path, "other").expect("switch");
        commit(path, "b.txt", b"b\n");
        switch_branch(path, "main").expect("switch");

        assert!(delete_branch(path, "other", told).is_err());
        assert!(state(path).branches.iter().any(|b| b.name == "other"));
    }
}
