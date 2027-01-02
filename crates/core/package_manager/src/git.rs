//! Fetching the exact commit over git. Each GitHub repository has one bare
//! repository in the cache. Nothing is ever checked out: files are written
//! from blobs, so no hook, filter, attribute, link or submodule of a package
//! has any effect.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use editor_task_queue::{ThreadRole, ThreadSpec};
use engine_fs::virtual_fs;
use git2::{
    AutotagOption, Direction, FetchOptions, Oid, ProxyOptions, Remote, RemoteCallbacks,
    RemoteRedirect, Repository,
};

use crate::id::GitHubRepo;
use crate::lfs::{self, Pointer};
use crate::project::disk_error;
use crate::sign_in::{Login, SignIn};
use crate::{refused, Context, Error, Result, GIT_SERVER_TIMEOUT_MS};

/// A cached repository past this is fetched anew.
const MAX_CACHED_REPO: u64 = 6 * 1024 * 1024 * 1024;
const MAX_OBJECTS: usize = 400_000;
const MAX_DEPTH: usize = 32;

/// A git operation that shows no sign of life for this long is given up: as
/// long as a server may stay silent ([`GIT_SERVER_TIMEOUT_MS`]).
const STALL: Duration = Duration::from_millis(GIT_SERVER_TIMEOUT_MS as u64);
/// How often a waiting operation looks for a cancel or a stall.
const POLL: Duration = Duration::from_millis(50);
/// How long a cancelled operation may take to stop by itself.
const UNWIND: Duration = Duration::from_secs(1);

enum Signal<T> {
    /// Something arrived; with it, how much of the objects is here.
    Alive(Option<usize>),
    /// git is being asked for a sign-in (`true`), or has answered. A person
    /// may take their time over it.
    Asking(bool),
    Done(T),
}

/// How a git operation says that it still moves, and hears that nobody waits
/// for it any more.
struct Pulse<T> {
    signals: mpsc::Sender<Signal<T>>,
    given_up: Arc<AtomicBool>,
}

impl<T> Pulse<T> {
    /// `false` once the operation is given up: its callback then ends it.
    fn beat(&self, percent: Option<usize>) -> bool {
        // Nobody listens after a stall.
        let _ = self.signals.send(Signal::Alive(percent));
        !self.given_up.load(Ordering::Relaxed)
    }

    fn asking(&self, asking: bool) {
        let _ = self.signals.send(Signal::Asking(asking));
    }
}

/// Run `job` on a thread of its own and wait for it, unless it is cancelled or
/// gives no sign of life for `stall`.
///
/// libgit2 reaches https through WinHTTP on Windows with no receive timeout,
/// and asks its callbacks only when data arrives, so a call on a server that
/// stopped answering never returns and nothing can make it. Such a thread is
/// left behind, with its connection, until the server closes it or the program
/// ends. That is harmless to the project: a job only writes into the download
/// cache, and holds no lock of ours.
fn watched<T: Send + 'static>(
    what: &str,
    stall: Duration,
    cancel: &AtomicBool,
    mut percent: impl FnMut(usize),
    job: impl FnOnce(&Pulse<T>) -> T + Send + 'static,
) -> Result<T> {
    let (signals, heard) = mpsc::channel();
    let given_up = Arc::new(AtomicBool::new(false));
    let pulse = Pulse {
        signals,
        given_up: given_up.clone(),
    };
    let spec = ThreadSpec::new("package-fetch", ThreadRole::Io).owner("packages");
    editor_task_queue::spawn_thread(spec, move || {
        let done = job(&pulse);
        let _ = pulse.signals.send(Signal::Done(done));
    })
    .map_err(|e| Error::Fetch(format!("{what}: {e}")))?;
    let mut last = Instant::now();
    let mut asking = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            given_up.store(true, Ordering::Relaxed);
            // One that still receives ends at its next callback, and removes
            // what it half wrote.
            let until = Instant::now() + UNWIND;
            while let Ok(signal) =
                heard.recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                if matches!(signal, Signal::Done(_)) || Instant::now() >= until {
                    break;
                }
            }
            return Err(Error::Cancelled);
        }
        match heard.recv_timeout(POLL) {
            Ok(Signal::Done(done)) => return Ok(done),
            Ok(Signal::Alive(at)) => {
                last = Instant::now();
                if let Some(at) = at {
                    percent(at);
                }
            }
            Ok(Signal::Asking(now)) => {
                last = Instant::now();
                asking = now;
            }
            Err(mpsc::RecvTimeoutError::Timeout) if !asking && last.elapsed() >= stall => {
                given_up.store(true, Ordering::Relaxed);
                return Err(Error::Fetch(format!(
                    "{what}: the server stopped answering (nothing for {} seconds)",
                    stall.as_secs()
                )));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Fetch(format!("{what}: the download failed")));
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Origin {
    GitHub,
    Offline,
    /// Repositories at `<folder>/<owner>/<name>` on this machine: tests.
    Folder(PathBuf),
}

/// The most of GitHub's list of releases that is read.
const MAX_RELEASE_NOTES: u64 = 4 * 1024 * 1024;

/// A release as GitHub's web API tells of it.
#[derive(serde::Deserialize)]
pub(crate) struct ReleaseNote {
    pub(crate) tag_name: String,
    pub(crate) published_at: Option<String>,
    pub(crate) body: Option<String>,
}

/// Where repositories are, and where they are kept.
#[derive(Clone, Debug)]
pub struct Remotes {
    cache: PathBuf,
    origin: Origin,
    sign_in: Arc<SignIn>,
}

impl Remotes {
    fn new(cache: PathBuf, origin: Origin) -> Self {
        Self {
            sign_in: Arc::new(SignIn::github(&cache)),
            cache,
            origin,
        }
    }

    pub fn github(cache: impl Into<PathBuf>) -> Self {
        Self::new(cache.into(), Origin::GitHub)
    }

    /// Only what is in the cache: no network.
    pub fn offline(cache: impl Into<PathBuf>) -> Self {
        Self::new(cache.into(), Origin::Offline)
    }

    /// Repositories below a folder of this machine, for tests. No file a
    /// person or a package writes can ask for this.
    pub fn folder(cache: impl Into<PathBuf>, repositories: impl Into<PathBuf>) -> Self {
        Self::new(cache.into(), Origin::Folder(repositories.into()))
    }

    /// Repositories of a git server at `address`, signed in to with `sign_in`.
    #[cfg(test)]
    pub(crate) fn of_server(cache: &Path, address: &str, sign_in: SignIn) -> Self {
        Self {
            sign_in: Arc::new(sign_in),
            ..Self::folder(cache, address)
        }
    }

    pub(crate) fn cache(&self) -> &Path {
        &self.cache
    }

    fn url(&self, repo: &GitHubRepo) -> Result<String> {
        match &self.origin {
            Origin::GitHub => Ok(repo.url()),
            Origin::Offline => Err(Error::Offline(repo.to_string())),
            // Not joined as a path: it may be the address of a server, which
            // takes no `\` on Windows either.
            Origin::Folder(folder) => Ok(format!(
                "{}/{}/{}",
                folder.to_string_lossy(),
                repo.owner,
                repo.name
            )),
        }
    }

    pub(crate) fn cache_path(&self, repo: &GitHubRepo) -> PathBuf {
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
                start_of(&repository, commit, &path, most).map_err(git)
            }
            // A sign-in goes to github.com only, so what needs one is fetched.
            Origin::GitHub if self.sign_in.of(repo).is_some() => {
                let git = |e: git2::Error| fail(e.message().to_owned());
                let commit = Oid::from_str(commit).map_err(git)?;
                let repository = self.fetch(ctx, repo, commit)?;
                start_of(&repository, commit, &path, most).map_err(git)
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

    /// What GitHub shows of the releases of `repo`: each tag's day and notes.
    /// Empty where GitHub's web API is not asked: offline, tests and a
    /// repository that needs a sign-in.
    pub(crate) fn release_notes(
        &self,
        ctx: &Context<'_>,
        repo: &GitHubRepo,
    ) -> Result<Vec<ReleaseNote>> {
        if !matches!(self.origin, Origin::GitHub) || self.sign_in.of(repo).is_some() {
            return Ok(Vec::new());
        }
        let fail = |why: String| Error::Fetch(format!("{repo}, releases: {why}"));
        let mut url =
            reqwest::Url::parse("https://api.github.com").map_err(|e| fail(e.to_string()))?;
        url.path_segments_mut()
            .map_err(|()| fail("cannot be addressed".to_owned()))?
            .extend(["repos", repo.owner.as_str(), repo.name.as_str(), "releases"]);
        url.set_query(Some("per_page=100"));
        let client = lfs::client_builder()
            .timeout(Duration::from_secs(30))
            // Never to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| fail(e.to_string()))?;
        let mut response = client
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .map_err(|e| fail(e.to_string()))?;
        if !response.status().is_success() {
            return Err(fail(response.status().to_string()));
        }
        let body = lfs::read_body(ctx, &mut response, MAX_RELEASE_NOTES)?;
        serde_json::from_slice(&body).map_err(|e| fail(e.to_string()))
    }

    /// Whether GitHub shows `repo` only to those who sign in, which this then
    /// has done. Asks GitHub unless it is known.
    pub(crate) fn is_private(&self, ctx: &Context<'_>, repo: &GitHubRepo) -> Result<bool> {
        if self.sign_in.of(repo).is_none() {
            self.tags(ctx.cancel, repo)?;
        }
        Ok(self.sign_in.of(repo).is_some())
    }

    /// The tags of a repository and the commit each names now.
    pub(crate) fn tags(
        &self,
        cancel: &AtomicBool,
        repo: &GitHubRepo,
    ) -> Result<Vec<(String, Oid)>> {
        let mut tags = std::collections::BTreeMap::new();
        for (name, id) in self.refs(cancel, repo)? {
            let Some(tag) = name.strip_prefix("refs/tags/") else {
                continue;
            };
            // `tag^{}` is the commit an annotated tag points at.
            match tag.strip_suffix("^{}") {
                Some(tag) => {
                    tags.insert(tag.to_owned(), id);
                }
                None => {
                    tags.entry(tag.to_owned()).or_insert(id);
                }
            }
        }
        Ok(tags.into_iter().collect())
    }

    /// The newest commit of a repository's default branch.
    pub(crate) fn head(&self, cancel: &AtomicBool, repo: &GitHubRepo) -> Result<Oid> {
        self.refs(cancel, repo)?
            .into_iter()
            .find_map(|(name, id)| (name == "HEAD").then_some(id))
            .ok_or_else(|| Error::Fetch(format!("{repo} is empty")))
    }

    /// Every name a repository has, and what it names now.
    fn refs(&self, cancel: &AtomicBool, repo: &GitHubRepo) -> Result<Vec<(String, Oid)>> {
        let url = self.url(repo)?;
        let repository = self.open(repo)?;
        let remotes = self.clone();
        let of = repo.clone();
        watched(
            &repo.to_string(),
            STALL,
            cancel,
            |_| {},
            move |pulse| remotes.list_refs(&repository, &of, &url, pulse),
        )?
    }

    /// On the thread of [`watched`]: only a sign-in calls back.
    fn list_refs<T>(
        &self,
        repository: &Repository,
        repo: &GitHubRepo,
        url: &str,
        pulse: &Pulse<T>,
    ) -> Result<Vec<(String, Oid)>> {
        let fetch = |e: git2::Error| Error::Fetch(format!("{repo}: {}", e.message()));
        let mut remote = self.remote(repository, url)?;
        let mut proxy = ProxyOptions::new();
        proxy.auto();
        let mut callbacks = RemoteCallbacks::new();
        callbacks.credentials(self.sign_in.callback(repo, |asking| pulse.asking(asking)));
        let connection = remote
            .connect_auth(Direction::Fetch, Some(callbacks), Some(proxy))
            .map_err(fetch)?;
        let mut refs = Vec::new();
        for head in connection.list().map_err(fetch)? {
            // `name` panics on bytes that are not UTF-8, which a repository
            // may hold; such a name is not one of ours.
            let name =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| head.name().to_owned()));
            if let Ok(name) = name {
                refs.push((name, head.oid()));
            }
        }
        self.sign_in.worked(repo);
        Ok(refs)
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
        let remotes = self.clone();
        let of = repo.clone();
        let limit = ctx.limits.fetch_bytes;
        let mut shown = 0usize;
        let (repository, too_large, fetched) = watched(
            &repo.to_string(),
            STALL,
            ctx.cancel,
            |percent| {
                if percent != shown {
                    shown = percent;
                    (ctx.progress)(&format!("downloading {repo}: {percent}%"));
                }
            },
            move |pulse| {
                let too_large = Cell::new(false);
                let from = (&of, url.as_str());
                let fetched = remotes.download(&repository, from, commit, limit, &too_large, pulse);
                (repository, too_large.get(), fetched)
            },
        )?;
        ctx.checkpoint()?;
        if too_large {
            return refused(format!("{repo} is larger than a package may be"));
        }
        fetched?.map_err(|e| Error::Fetch(format!("{repo} at {commit}: {}", e.message())))?;
        if repository.find_commit(commit).is_err() {
            return Err(Error::Fetch(format!("{repo} has no commit {commit}")));
        }
        Ok(repository)
    }

    /// On the thread of [`watched`]: fetch `commit` of a repository and its
    /// address into `repository`.
    fn download<T>(
        &self,
        repository: &Repository,
        (repo, url): (&GitHubRepo, &str),
        commit: Oid,
        limit: u64,
        too_large: &Cell<bool>,
        pulse: &Pulse<T>,
    ) -> Result<std::result::Result<(), git2::Error>> {
        let mut remote = self.remote(repository, url)?;
        let mut callbacks = RemoteCallbacks::new();
        callbacks.credentials(self.sign_in.callback(repo, |asking| pulse.asking(asking)));
        callbacks.transfer_progress(|progress| {
            let over =
                progress.received_bytes() as u64 > limit || progress.total_objects() > MAX_OBJECTS;
            if over {
                too_large.set(true);
            }
            let received = progress.received_objects().saturating_mul(100);
            // No percentage before the number of objects is known.
            let percent = received.checked_div(progress.total_objects());
            pulse.beat(percent) && !over
        });
        // What the server says while it counts and packs.
        callbacks.sideband_progress(|_| pulse.beat(None));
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
        if result.is_ok() {
            self.sign_in.worked(repo);
        }
        Ok(result)
    }

    /// The login that the LFS server of `repo` is asked with: the one the
    /// repository was opened with, or git's once the server `asked` for one.
    fn lfs_login(
        &self,
        ctx: &Context<'_>,
        repo: &GitHubRepo,
        asked: bool,
    ) -> Result<Option<Login>> {
        if !asked {
            return Ok(self.sign_in.of(repo));
        }
        let (sign_in, of) = (self.sign_in.clone(), repo.clone());
        let what = format!("{repo}, Git LFS");
        let login = watched(
            &what,
            STALL,
            ctx.cancel,
            |_| {},
            move |pulse| {
                pulse.asking(true);
                sign_in.ask(&of)
            },
        )?;
        login
            .map(Some)
            .map_err(|why| Error::Fetch(format!("{what}: {why}")))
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
            Origin::GitHub => lfs::download(
                ctx,
                repo,
                &missing,
                &|asked| self.lfs_login(ctx, repo, asked),
                &|oid| self.lfs_object(oid),
            ),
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

/// The file at `path` in `commit`: at most `most` bytes and one more. `None`
/// when there is none.
fn start_of(
    repository: &Repository,
    commit: Oid,
    path: &str,
    most: usize,
) -> std::result::Result<Option<Vec<u8>>, git2::Error> {
    let tree = repository.find_commit(commit)?.tree()?;
    let Ok(entry) = tree.get_path(Path::new(path)) else {
        return Ok(None);
    };
    let blob = repository.find_blob(entry.id())?;
    let data = blob.content();
    Ok(Some(data[..data.len().min(most + 1)].to_vec()))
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
    use std::io::{Read, Write};
    use std::net::TcpListener;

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

    /// A git server that begins its answer and then says nothing more, with
    /// the connection left open.
    fn silent_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/acme/pack.git", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = [0; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\n\
                      Content-Type: application/x-git-upload-pack-advertisement\r\n\
                      Content-Length: 1000\r\n\r\n\
                      001e# service=git-upload-pack\n",
                );
                held.push(stream);
            }
        });
        url
    }

    const SHORT: Duration = Duration::from_secs(2);

    #[test]
    fn a_server_that_stops_answering_is_given_up() {
        let temp = tempfile::tempdir().unwrap();
        // Not `github`: its https cannot be served here.
        let remotes = Remotes::folder(temp.path().join("cache"), temp.path());
        let repo = GitHubRepo::parse("acme/pack").unwrap();
        let url = silent_server();
        let commit = Oid::from_str(&"a".repeat(40)).unwrap();
        let started = Instant::now();

        let repository = remotes.open(&repo).unwrap();
        let (worker, of, address) = (remotes.clone(), repo.clone(), url.clone());
        let listed = watched(
            "acme/pack",
            SHORT,
            &AtomicBool::new(false),
            |_| {},
            move |pulse| worker.list_refs(&repository, &of, &address, pulse),
        );
        assert!(
            matches!(&listed, Err(Error::Fetch(why)) if why.contains("stopped answering")),
            "{listed:?}"
        );

        let repository = remotes.open(&repo).unwrap();
        let worker = remotes;
        let fetched = watched(
            "acme/pack",
            SHORT,
            &AtomicBool::new(false),
            |_| {},
            move |pulse| {
                let too_large = Cell::new(false);
                worker.download(
                    &repository,
                    (&repo, &url),
                    commit,
                    u64::MAX,
                    &too_large,
                    pulse,
                )
            },
        );
        assert!(
            matches!(&fetched, Err(Error::Fetch(why)) if why.contains("stopped answering")),
            "{fetched:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn waiting_ends_on_a_cancel_and_not_while_data_arrives() {
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        let done = watched(
            "slow",
            SHORT,
            &cancel,
            |percent| seen = percent,
            |pulse: &Pulse<bool>| {
                // Longer than the stall in all, never silent for that long.
                (1..=6).all(|step| {
                    std::thread::sleep(Duration::from_millis(500));
                    pulse.beat(Some(step))
                })
            },
        );
        assert!(matches!(done, Ok(true)), "{done:?}");
        assert_eq!(seen, 6);

        cancel.store(true, Ordering::Relaxed);
        let (release, held) = mpsc::channel::<()>();
        let cancelled = watched(
            "stuck",
            SHORT,
            &cancel,
            |_| {},
            move |_| {
                let _ = held.recv();
            },
        );
        assert!(matches!(cancelled, Err(Error::Cancelled)));
        drop(release);
    }
}
