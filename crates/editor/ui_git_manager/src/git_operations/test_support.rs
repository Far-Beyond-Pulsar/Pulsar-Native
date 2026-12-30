//! Throwaway repositories for the tests of the git operations.

use super::{RepositoryProbe, commit_staged_changes, probe_repository, stage_file};
use crate::models::RepositoryState;
use std::path::Path;
use tempfile::TempDir;

/// A repository with one commit holding `a.txt`.
pub(crate) fn repository() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    super::init_repository(dir.path()).expect("init");
    let mut config = git2::Repository::open(dir.path())
        .and_then(|repo| repo.config())
        .expect("config");
    config.set_str("user.name", "Pulsar Test").expect("name");
    config
        .set_str("user.email", "test@example.com")
        .expect("email");
    // The same bytes on every platform.
    config.set_str("core.autocrlf", "false").expect("autocrlf");
    commit(dir.path(), "a.txt", b"one\n");
    dir
}

pub(crate) fn write(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(dir.join(name), bytes).expect("write file");
}

pub(crate) fn read(dir: &Path, name: &str) -> Vec<u8> {
    std::fs::read(dir.join(name)).expect("read file")
}

pub(crate) fn commit(dir: &Path, name: &str, bytes: &[u8]) {
    write(dir, name, bytes);
    stage_file(dir, name).expect("stage");
    commit_staged_changes(dir, &format!("write {name}")).expect("commit");
}

pub(crate) fn state(dir: &Path) -> RepositoryState {
    match probe_repository(dir).expect("probe") {
        RepositoryProbe::Repository(state) => *state,
        RepositoryProbe::NotARepository => panic!("expected a repository"),
    }
}
