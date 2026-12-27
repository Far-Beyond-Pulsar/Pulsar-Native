//! Fetching the exact commit over git. Each GitHub repository has one bare
//! repository in the cache. Nothing is ever checked out: files are written
//! from blobs, so no hook, filter, attribute, link or submodule of a package
//! has any effect.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::virtual_fs;
use git2::{
    AutotagOption, Direction, FetchOptions, Oid, ProxyOptions, Remote, RemoteCallbacks,
    RemoteRedirect, Repository,
};

use crate::id::GitHubRepo;
use crate::lfs::{self, Pointer};
use crate::project::disk_error;
use crate::{refused, Context, Error, Result};

/// A cached repository past this is fetched anew.
const MAX_CACHED_REPO: u64 = 6 * 1024 * 1024 * 1024;
const MAX_OBJECTS: usize = 400_000;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug)]
enum Origin {
    GitHub,
    Offline,
    /// Repositories at `<folder>/<owner>/<name>` on this machine: tests.
    Folder(PathBuf),
}

/// Where repositories are, and where they are kept.
#[derive(Clone, Debug)]
pub struct Remotes {
    cache: PathBuf,
    origin: Origin,
}

impl Remotes {
    pub fn github(cache: impl Into<PathBuf>) -> Self {
        Self {
            cache: cache.into(),
            origin: Origin::GitHub,
        }
    }

    /// Only what is in the cache: no network.
    pub fn offline(cache: impl Into<PathBuf>) -> Self {
        Self {
            cache: cache.into(),
            origin: Origin::Offline,
        }
    }

    /// Repositories below a folder of this machine, for tests. No file a
    /// person or a package writes can ask for this.
    pub fn folder(cache: impl Into<PathBuf>, repositories: impl Into<PathBuf>) -> Self {
        Self {
            cache: cache.into(),
            origin: Origin::Folder(repositories.into()),
        }
    }

    pub(crate) fn cache(&self) -> &Path {
        &self.cache
    }

    fn url(&self, repo: &GitHubRepo) -> Result<String> {
        match &self.origin {
            Origin::GitHub => Ok(repo.url()),
            Origin::Offline => Err(Error::Offline(repo.to_string())),
            Origin::Folder(folder) => Ok(folder
                .join(&repo.owner)
                .join(&repo.name)
                .to_string_lossy()
                .into_owned()),
        }
    }

    fn cache_path(&self, repo: &GitHubRepo) -> PathBuf {
        // An owner has no `_`, so two repositories never share a folder.
        self.cache.join(format!(
            "{}__{}.git",
            repo.owner.to_ascii_lowercase(),
            repo.name.to_ascii_lowercase()
        ))
    }

    fn open(&self, repo: &GitHubRepo) -> Result<Repository> {
        let path = self.cache_path(repo);
        let mut found = None;
        if virtual_fs::is_dir(&path) {
            match Repository::open_bare(&path) {
                Ok(repository) => found = Some(repository),
                // Left half made: it is a cache.
                Err(_) => virtual_fs::delete_path(&path).map_err(|e| disk_error(&path, e))?,
            }
        }
        let repository = match found {
            Some(repository) => repository,
            None => {
                virtual_fs::create_dir_all(&self.cache).map_err(|e| disk_error(&self.cache, e))?;
                Repository::init_bare(&path).map_err(|e| disk_error(&path, e))?
            }
        };
        never_redirect(&repository).map_err(|e| disk_error(&path, e))?;
        Ok(repository)
    }

    /// A remote of `url` as written. The person's own git configuration can
    /// rewrite an address (`url.<base>.insteadOf`), to ssh or to another
    /// host; packages are fetched from https://github.com only.
    fn remote<'r>(&self, repository: &'r Repository, url: &str) -> Result<Remote<'r>> {
        let remote = repository
            .remote_anonymous(url)
            .map_err(|e| Error::Fetch(format!("{url}: {}", e.message())))?;
        if matches!(self.origin, Origin::GitHub) && remote.url().ok() != Some(url) {
            return refused(format!(
                "your git configuration rewrites {url} (url.<base>.insteadOf): packages are only fetched from https://github.com"
            ));
        }
        Ok(remote)
    }

    /// The file `name` of `folder` at `commit`, without fetching the
    /// repository; `None` when there is none. At most `most` bytes and one
    /// more are read.
    pub(crate) fn raw_file(
        &self,
        ctx: &Context<'_>,
        repo: &GitHubRepo,
        commit: &str,
        folder: Option<&str>,
        name: &str,
        most: usize,
    ) -> Result<Option<Vec<u8>>> {
        let fail = |why: String| Error::Fetch(format!("{repo}, {name}: {why}"));
        let path = match folder {
            Some(folder) => format!("{folder}/{name}"),
            None => name.to_owned(),
        };
        match &self.origin {
            Origin::Offline => Err(Error::Offline(repo.to_string())),
            Origin::Folder(folder) => {
                let git = |e: git2::Error| fail(e.message().to_owned());
                let repository = Repository::open_bare(folder.join(&repo.owner).join(&repo.name))
                    .map_err(git)?;
                let commit = Oid::from_str(commit).map_err(git)?;
                let tree = repository
                    .find_commit(commit)
                    .and_then(|commit| commit.tree())
                    .map_err(git)?;
                let Ok(entry) = tree.get_path(Path::new(&path)) else {
                    return Ok(None);
                };
                let blob = repository.find_blob(entry.id()).map_err(git)?;
                let data = blob.content();
                Ok(Some(data[..data.len().min(most + 1)].to_vec()))
            }
            Origin::GitHub => {
                let mut url = reqwest::Url::parse("https://raw.githubusercontent.com")
                    .map_err(|e| fail(e.to_string()))?;
                url.path_segments_mut()
                    .map_err(|()| fail("cannot be addressed".to_owned()))?
                    .extend([repo.owner.as_str(), repo.name.as_str(), commit])
                    .extend(path.split('/'));
                let client = lfs::client_builder()
                    .timeout(Duration::from_secs(30))
                    // Never to another host.
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|e| fail(e.to_string()))?;
                let mut response = client.get(url).send().map_err(|e| fail(e.to_string()))?;
                if response.status() == reqwest::StatusCode::NOT_FOUND {
                    return Ok(None);
                }
                if !response.status().is_success() {
                    return Err(fail(response.status().to_string()));
                }
                lfs::read_body(ctx, &mut response, most as u64).map(Some)
            }
        }
    }

    /// The tags of a repository and the commit each names now.
    pub(crate) fn tags(&self, repo: &GitHubRepo) -> Result<Vec<(String, Oid)>> {
        let url = self.url(repo)?;
        let fetch = |e: git2::Error| Error::Fetch(format!("{repo}: {}", e.message()));
        let repository = self.open(repo)?;
        let mut remote = self.remote(&repository, &url)?;
        let mut proxy = ProxyOptions::new();
        proxy.auto();
        let connection = remote
            .connect_auth(Direction::Fetch, None, Some(proxy))
            .map_err(fetch)?;
        let mut tags = std::collections::BTreeMap::new();
        for head in connection.list().map_err(fetch)? {
            // `name` panics on bytes that are not UTF-8, which a repository
            // may hold; such a tag is not one of ours.
            let name =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| head.name().to_owned()));
            let Ok(name) = name else { continue };
            let Some(tag) = name.strip_prefix("refs/tags/") else {
                continue;
            };
            // `tag^{}` is the commit an annotated tag points at.
            match tag.strip_suffix("^{}") {
                Some(tag) => {
                    tags.insert(tag.to_owned(), head.oid());
                }
                None => {
                    tags.entry(tag.to_owned()).or_insert(head.oid());
                }
            }
        }
        Ok(tags.into_iter().collect())
    }

    /// The cached repository, holding `commit`.
    pub(crate) fn fetch(
        &self,
        ctx: &Context<'_>,
        repo: &GitHubRepo,
        commit: Oid,
    ) -> Result<Repository> {
        ctx.checkpoint()?;
        if folder_bytes(&self.cache_path(repo), 0) > MAX_CACHED_REPO {
            let path = self.cache_path(repo);
            virtual_fs::delete_path(&path).map_err(|e| disk_error(&path, e))?;
        }
        let repository = self.open(repo)?;
        if repository.find_commit(commit).is_ok() {
            return Ok(repository);
        }
        let url = self.url(repo)?;
        (ctx.progress)(&format!("downloading {repo}"));
        let too_large = Cell::new(false);
        let mut shown = 0usize;
        let fetched = {
            let mut remote = self.remote(&repository, &url)?;
            let mut callbacks = RemoteCallbacks::new();
            callbacks.transfer_progress(|progress| {
                let over = progress.received_bytes() as u64 > ctx.limits.fetch_bytes
                    || progress.total_objects() > MAX_OBJECTS;
                if over {
                    too_large.set(true);
                }
                let received = progress.received_objects().saturating_mul(100);
                // No percentage before the number of objects is known.
                if let Some(percent) = received.checked_div(progress.total_objects()) {
                    if percent != shown {
                        shown = percent;
                        (ctx.progress)(&format!("downloading {repo}: {percent}%"));
                    }
                }
                !over && ctx.checkpoint().is_ok()
            });
            let mut proxy = ProxyOptions::new();
            proxy.auto();
            let mut options = FetchOptions::new();
            options
                .remote_callbacks(callbacks)
                .proxy_options(proxy)
                .download_tags(AutotagOption::None)
                // Never to another host. (The listing of tags reads the same
                // from the repository's configuration.)
                .follow_redirects(RemoteRedirect::None);
            // One commit, not its history. A repository on this disk cannot
            // be fetched that way.
            if matches!(self.origin, Origin::GitHub) {
                options.depth(1);
            }
            let refspec = format!("{commit}:refs/pulsar/{commit}");
            let result = remote.fetch(&[refspec.as_str()], Some(&mut options), None);
            result
        };
        ctx.checkpoint()?;
        if too_large.get() {
            return refused(format!("{repo} is larger than a package may be"));
        }
        fetched.map_err(|e| Error::Fetch(format!("{repo} at {commit}: {}", e.message())))?;
        if repository.find_commit(commit).is_err() {
            return Err(Error::Fetch(format!("{repo} has no commit {commit}")));
        }
        Ok(repository)
    }

    /// Where the LFS object `oid` is kept. `oid` is 64 hex digits.
    pub(crate) fn lfs_object(&self, oid: &str) -> PathBuf {
        self.cache.join("lfs").join(oid)
    }

    /// Have every object of `wanted` in the cache, each checked against its
    /// pointer.
    pub(crate) fn fetch_lfs(
        &self,
        ctx: &Context<'_>,
        repo: &GitHubRepo,
        wanted: &[Pointer],
    ) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        let mut missing = Vec::new();
        for pointer in wanted {
            ctx.checkpoint()?;
            if seen.insert(pointer.oid.as_str())
                && !lfs::is_object(&self.lfs_object(&pointer.oid), pointer)
            {
                missing.push(pointer.clone());
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        match &self.origin {
            Origin::GitHub => lfs::download(ctx, repo, &missing, &|oid| self.lfs_object(oid)),
            Origin::Offline => Err(Error::Offline(repo.to_string())),
            Origin::Folder(folder) => {
                let objects = folder
                    .join(&repo.owner)
                    .join(&repo.name)
                    .join("lfs-objects");
                for pointer in &missing {
                    let from = objects.join(&pointer.oid);
                    let data = virtual_fs::read_file(&from).map_err(|e| {
                        Error::Fetch(format!("{repo} has no Git LFS object: {e:#}"))
                    })?;
                    lfs::store(&self.lfs_object(&pointer.oid), pointer, &data)?;
                }
                Ok(())
            }
        }
    }
}

/// libgit2 otherwise follows a redirect to any host.
fn never_redirect(repository: &Repository) -> std::result::Result<(), git2::Error> {
    let mut config = repository.config()?;
    if config.get_bool("http.followRedirects").ok() != Some(false) {
        config.set_bool("http.followRedirects", false)?;
    }
    Ok(())
}

fn folder_bytes(path: &Path, depth: usize) -> u64 {
    if depth > MAX_DEPTH {
        return 0;
    }
    virtual_fs::list_dir(path)
        .unwrap_or_default()
        .into_iter()
        .map(|entry| {
            if entry.is_dir {
                folder_bytes(&path.join(&entry.name), depth + 1)
            } else {
                entry.size
            }
        })
        .sum()
}

/// A file of a commit.
#[derive(Clone, Debug)]
pub(crate) struct Blob {
    pub path: String,
    pub id: Oid,
    /// Of the file as written: of the LFS object, where the blob points at one.
    pub size: u64,
    pub lfs: Option<Pointer>,
}

/// The files of `folder` (the root without one) at `commit`, with sizes read
/// from the object headers, so nothing is unpacked before it was measured.
pub(crate) fn list(
    ctx: &Context<'_>,
    repository: &Repository,
    commit: Oid,
    folder: Option<&str>,
) -> Result<Vec<Blob>> {
    let git = |e: git2::Error| Error::Fetch(e.message().to_owned());
    let mut tree = repository
        .find_commit(commit)
        .and_then(|c| c.tree())
        .map_err(git)?;
    if let Some(folder) = folder {
        let found = tree
            .get_path(Path::new(folder))
            .ok()
            .filter(|entry| entry.filemode() == 0o040000)
            .and_then(|entry| repository.find_tree(entry.id()).ok());
        let Some(found) = found else {
            return refused(format!(
                "the repository has no folder `{folder}` at {commit}"
            ));
        };
        tree = found;
    }
    let mut walk = Walk {
        ctx,
        repository,
        files: Vec::new(),
        entries: 0,
        bytes: 0,
    };
    walk.tree(&tree, "", 0)?;
    Ok(walk.files)
}

struct Walk<'a, 'b> {
    ctx: &'a Context<'b>,
    repository: &'a Repository,
    files: Vec<Blob>,
    entries: usize,
    bytes: u64,
}

impl Walk<'_, '_> {
    fn tree(&mut self, tree: &git2::Tree<'_>, prefix: &str, depth: usize) -> Result<()> {
        self.ctx.checkpoint()?;
        let limits = self.ctx.limits;
        let git = |e: git2::Error| Error::Fetch(e.message().to_owned());
        // Copied out, so that nothing borrows `self` across the recursion.
        let repository: &Repository = self.repository;
        let odb = repository.odb().map_err(git)?;
        for entry in tree.iter() {
            // Folders count too: one tree may name the same subtree many times.
            self.entries += 1;
            if self.entries > limits.files.saturating_mul(2) || depth > MAX_DEPTH {
                return refused("the package has too many files or folders");
            }
            let Ok(name) = std::str::from_utf8(entry.name_bytes()) else {
                return refused(format!("`{prefix}` holds a name that is not UTF-8"));
            };
            if name.contains('/') {
                return refused(format!("`{prefix}` holds a name with a `/` in it"));
            }
            let path = format!("{prefix}{name}");
            match entry.filemode() {
                0o040000 => {
                    let subtree = repository.find_tree(entry.id()).map_err(git)?;
                    self.tree(&subtree, &format!("{path}/"), depth + 1)?;
                }
                0o100644 | 0o100664 | 0o100755 => {
                    let (size, _) = odb.read_header(entry.id()).map_err(git)?;
                    let mut size = size as u64;
                    let mut pointer = None;
                    if size < lfs::MOST_POINTER {
                        let blob = repository.find_blob(entry.id()).map_err(git)?;
                        pointer = lfs::pointer(blob.content());
                        if let Some(pointer) = &pointer {
                            size = pointer.size;
                        }
                    }
                    self.bytes = self.bytes.saturating_add(size);
                    if size > limits.file_bytes {
                        return refused(format!("`{path}` is too large for a package"));
                    }
                    if self.bytes > limits.package_bytes || self.files.len() >= limits.files {
                        return refused("the package is larger than a package may be");
                    }
                    self.files.push(Blob {
                        path,
                        id: entry.id(),
                        size,
                        lfs: pointer,
                    });
                }
                0o120000 => return refused(format!("`{path}` is a symbolic link")),
                0o160000 => return refused(format!("`{path}` is a git submodule")),
                _ => return refused(format!("`{path}` is not a plain file")),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewritten_address_is_refused_and_no_redirect_leaves_the_host() {
        let temp = tempfile::tempdir().unwrap();
        let remotes = Remotes::github(temp.path());
        let repo = GitHubRepo::parse("acme/pack").unwrap();
        let repository = remotes.open(&repo).unwrap();
        let config = repository.config().unwrap();
        assert!(!config.get_bool("http.followRedirects").unwrap());
        repository
            .config()
            .unwrap()
            .set_str(
                "url.https://elsewhere.invalid/.insteadOf",
                "https://github.com/",
            )
            .unwrap();
        let repository = remotes.open(&repo).unwrap();
        assert!(remotes.remote(&repository, &repo.url()).is_err());
    }
}
