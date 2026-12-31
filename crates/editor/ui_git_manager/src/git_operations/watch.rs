//! When to read a repository again. Reading its state costs time that grows
//! with the project, so it is read after something changed: a file the editor
//! or its project watcher saw, or one of git's own files, which a command in a
//! terminal rewrites. Once a minute it is read anyway, for what neither sees.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use git2::Repository;

/// How often [`RepositoryWatch::changed`] is worth asking. It reads a number
/// and the dates of a few files, not the repository.
pub const LOOK: Duration = Duration::from_millis(500);
const AT_LEAST_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct RepositoryWatch {
    project: PathBuf,
    /// The repository's own folder, and the one its refs are in (they differ
    /// in a linked worktree). `None` until there is a repository.
    folders: Option<(PathBuf, PathBuf)>,
    seen: Option<(u64, u64)>,
    read_at: Instant,
}

impl RepositoryWatch {
    pub fn new(project: PathBuf) -> Self {
        Self {
            project,
            folders: None,
            seen: None,
            read_at: Instant::now(),
        }
    }

    /// Whether the repository should be read now: always the first time, then
    /// after a change. Blocking.
    pub fn changed(&mut self) -> bool {
        if self.folders.is_none() {
            self.folders = Repository::discover(&self.project)
                .ok()
                .map(|repo| (repo.path().to_owned(), repo.commondir().to_owned()));
        }
        let files = self
            .folders
            .as_ref()
            .map_or(0, |(own, common)| stamp(own, common));
        let now = (engine_fs::events::generation(), files);
        if self.seen == Some(now) && self.read_at.elapsed() < AT_LEAST_EVERY {
            return false;
        }
        self.seen = Some(now);
        self.read_at = Instant::now();
        true
    }
}

/// The dates and sizes of the files a git command rewrites.
fn stamp(own: &Path, common: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    for name in ["HEAD", "index", "MERGE_HEAD", "FETCH_HEAD"] {
        hash_file(&own.join(name), &mut hasher);
    }
    hash_file(&common.join("packed-refs"), &mut hasher);
    hash_file(&common.join("config"), &mut hasher);
    hash_folder(&common.join("refs"), &mut hasher);
    hasher.finish()
}

// Git's own files on the local disk, where libgit2 reads them; `FsMetadata`
// has only whole seconds.
#[expect(clippy::disallowed_methods)]
fn hash_file(path: &Path, hasher: &mut DefaultHasher) {
    if let Ok(data) = std::fs::metadata(path) {
        path.hash(hasher);
        data.len().hash(hasher);
        data.modified().ok().hash(hasher);
    }
}

#[expect(clippy::disallowed_methods)]
fn hash_folder(folder: &Path, hasher: &mut DefaultHasher) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            hash_folder(&path, hasher);
        } else {
            hash_file(&path, hasher);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commit_staged_changes, init_repository, stage_file};

    #[test]
    #[expect(clippy::disallowed_methods)]
    fn a_repository_is_read_again_only_after_a_change() {
        let folder = tempfile::tempdir().unwrap();
        let mut watch = RepositoryWatch::new(folder.path().to_owned());
        assert!(watch.changed(), "the first time");
        init_repository(folder.path()).unwrap();
        assert!(watch.changed(), "a repository appeared");
        std::fs::write(folder.path().join("a.txt"), "one").unwrap();
        // A commit made as a terminal would: nothing but git's files says so.
        stage_file(folder.path(), "a.txt").unwrap();
        assert!(watch.changed(), "staged");
        commit_staged_changes(folder.path(), "one").unwrap();
        assert!(watch.changed(), "committed");
        watch.read_at = Instant::now() - AT_LEAST_EVERY;
        assert!(watch.changed(), "once a minute");
    }
}
