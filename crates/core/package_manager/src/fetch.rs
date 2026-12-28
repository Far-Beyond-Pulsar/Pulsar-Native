//! Finding releases, and reading the package of a commit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use engine_fs::virtual_fs;
use git2::Oid;
use semver::Version;

use crate::content::Limits;
use crate::git;
use crate::id::{check_package_id, is_commit, GitHubRepo};
use crate::lock::{Lock, LockedPackage};
use crate::manifest::{Manifest, MANIFEST_FILE};
use crate::resolve::{Catalog, Loaded, Source, Want};
use crate::snapshot::{inspect, inspect_folder, Origin, Snapshot};
use crate::store;
use crate::trust;
use crate::{refused, Context, Error, Result};

/// A release of a repository.
pub(crate) struct Release {
    pub(crate) version: Version,
    /// The package a `<id>-v1.0.0` tag names.
    pub(crate) id: Option<String>,
    pub(crate) commit: Oid,
}

pub(crate) fn releases(tags: Vec<(String, Oid)>) -> Vec<Release> {
    let mut found: Vec<Release> = tags
        .into_iter()
        .filter_map(|(tag, commit)| {
            let (id, version) = match tag.strip_prefix('v') {
                Some(version) => (None, version),
                None => {
                    let (id, version) = tag.rsplit_once("-v")?;
                    check_package_id(id).ok()?;
                    (Some(id.to_owned()), version)
                }
            };
            Some(Release {
                version: Version::parse(version).ok()?,
                id,
                commit,
            })
        })
        .collect();
    found.sort_by(|a, b| b.version.cmp(&a.version));
    found
}

/// The releases of the package `id`, newest first: its own tags when the
/// repository has them, the plain ones otherwise.
pub(crate) fn releases_of<'a>(releases: &'a [Release], id: Option<&str>) -> Vec<&'a Release> {
    let own: Vec<&Release> = releases
        .iter()
        .filter(|r| id.is_some() && r.id.as_deref() == id)
        .collect();
    if own.is_empty() {
        releases.iter().filter(|r| r.id.is_none()).collect()
    } else {
        own
    }
}

/// Add `bytes` read from a repository to what one plan has read, and stop past
/// twice what a project may hold. The project's limit is checked only once every
/// version is chosen, and until then each package a manifest or a lock names is
/// downloaded in full. Twice, because older versions are read too.
pub(crate) fn count_read(total: &mut u64, bytes: u64, limits: Limits) -> Result<()> {
    *total = total.saturating_add(bytes);
    if *total > limits.project_bytes.saturating_mul(2) {
        return refused(
            "these packages are too large: reading them would download more than twice what a project may hold",
        );
    }
    Ok(())
}

pub(crate) struct Fetcher<'a, 'b> {
    pub(crate) ctx: &'a Context<'b>,
    pub(crate) project: &'a Path,
    pins: Lock,
    /// Bytes of the packages read from git so far.
    read_bytes: u64,
    tags: BTreeMap<String, Vec<(String, Oid)>>,
    snapshots: BTreeMap<(String, Option<String>, String), Arc<Snapshot>>,
}

impl<'a, 'b> Fetcher<'a, 'b> {
    pub(crate) fn new(ctx: &'a Context<'b>, project: &'a Path, pins: Lock) -> Self {
        Self {
            ctx,
            project,
            pins,
            read_bytes: 0,
            tags: BTreeMap::new(),
            snapshots: BTreeMap::new(),
        }
    }

    pub(crate) fn tags(&mut self, repo: &GitHubRepo) -> Result<Vec<(String, Oid)>> {
        let key = repo.to_string().to_ascii_lowercase();
        if let Some(tags) = self.tags.get(&key) {
            return Ok(tags.clone());
        }
        self.ctx.checkpoint()?;
        (self.ctx.progress)(&format!("reading the versions of {repo}"));
        let tags = self.ctx.remotes.tags(self.ctx.cancel, repo)?;
        self.tags.insert(key, tags.clone());
        Ok(tags)
    }

    fn pin(&self, source: &Source) -> impl Iterator<Item = &LockedPackage> {
        let source = source.clone();
        self.pins.packages.iter().filter(move |p| {
            GitHubRepo::parse(&p.github).is_ok_and(|repo| repo.same(&source.repo))
                && p.folder == source.folder
        })
    }

    /// The package of `source` at `commit`: from the store when the lock knows
    /// it and this machine verified the folder ([`trust`]), from git otherwise.
    pub(crate) fn read(&mut self, source: &Source, commit: &str) -> Result<Arc<Snapshot>> {
        let key = (
            source.repo.to_string().to_ascii_lowercase(),
            source.folder.clone(),
            commit.to_owned(),
        );
        if let Some(snapshot) = self.snapshots.get(&key) {
            return Ok(snapshot.clone());
        }
        let pinned = self.pin(source).find(|p| p.commit == commit).cloned();
        let mut stored = None;
        if let Some(pin) = &pinned {
            let dir = store::root(self.project).join(pin.folder_name());
            if trust::is_trusted(self.ctx.remotes.cache(), &dir, &pin.sha256) {
                match inspect_folder(self.ctx, &dir) {
                    Ok(snapshot) if snapshot.sha256 == pin.sha256 => stored = Some(snapshot),
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    // Edited or half there: written again from git.
                    _ => {}
                }
            }
        }
        let snapshot = match stored {
            Some(snapshot) => snapshot,
            None => {
                let snapshot = self.read_git(source, commit)?;
                count_read(&mut self.read_bytes, snapshot.bytes, self.ctx.limits)?;
                snapshot
            }
        };
        if let Some(pin) = pinned {
            if snapshot.sha256 != pin.sha256 {
                return refused(format!(
                    "the files of `{}` at {commit} are not the ones Pulsar.lock records",
                    pin.id
                ));
            }
        }
        let snapshot = Arc::new(snapshot);
        self.snapshots.insert(key, snapshot.clone());
        Ok(snapshot)
    }

    fn read_git(&mut self, source: &Source, commit: &str) -> Result<Snapshot> {
        let oid = Oid::from_str(commit)
            .map_err(|_| Error::Refused(format!("`{commit}` is not a commit")))?;
        let repository = self.ctx.remotes.fetch(self.ctx, &source.repo, oid)?;
        let blobs = git::list(self.ctx, &repository, oid, source.folder.as_deref())?;
        let pointers: Vec<_> = blobs.iter().filter_map(|b| b.lfs.clone()).collect();
        self.ctx
            .remotes
            .fetch_lfs(self.ctx, &source.repo, &pointers)?;
        let remotes = &self.ctx.remotes;
        let ids: BTreeMap<&str, &git::Blob> = blobs.iter().map(|b| (b.path.as_str(), b)).collect();
        let names = blobs.iter().map(|b| b.path.clone()).collect();
        let origin = Origin::Git {
            repository: repository.path().to_path_buf(),
            blobs: blobs.clone(),
        };
        inspect(self.ctx, origin, names, &mut |name| {
            ids.get(name)
                .and_then(|blob| match &blob.lfs {
                    Some(pointer) => virtual_fs::read_file(&remotes.lfs_object(&pointer.oid)).ok(),
                    None => repository
                        .find_blob(blob.id)
                        .ok()
                        .map(|blob| blob.content().to_vec()),
                })
                .ok_or_else(|| Error::Fetch(format!("`{name}` is missing from the download")))
        })
    }

    /// The commit `rev` names: itself when written in full, else the locked
    /// one or a tag that starts with it.
    pub(crate) fn commit_of(
        &mut self,
        id: Option<&str>,
        source: &Source,
        rev: &str,
    ) -> Result<String> {
        if is_commit(rev) {
            return Ok(rev.to_owned());
        }
        let locked = self
            .pin(source)
            .find(|p| Some(p.id.as_str()) == id && p.commit.starts_with(rev));
        if let Some(pin) = locked {
            return Ok(pin.commit.clone());
        }
        let found: BTreeSet<String> = self
            .tags(&source.repo)?
            .into_iter()
            .map(|(_, commit)| commit.to_string())
            .filter(|commit| commit.starts_with(rev))
            .collect();
        match found.into_iter().collect::<Vec<_>>().as_slice() {
            [commit] => Ok(commit.clone()),
            _ => refused(format!(
                "write all 40 characters of the commit `{rev}` of {}: a part of it cannot be looked up",
                source.repo
            )),
        }
    }
}

impl Fetcher<'_, '_> {
    /// The commit of the package `id` that `want` means.
    pub(crate) fn commit_for(&mut self, id: &str, source: &Source, want: &Want) -> Result<String> {
        let version = match want {
            Want::Commit(commit) => return Ok(commit.clone()),
            Want::AtLeast(version) => version,
        };
        let locked = self
            .pin(source)
            .find(|p| p.id == id && p.version == version.to_string())
            .map(|p| p.commit.clone());
        if let Some(commit) = locked {
            return Ok(commit);
        }
        let releases = releases(self.tags(&source.repo)?);
        let Some(release) = releases_of(&releases, Some(id))
            .into_iter()
            .find(|r| r.version == *version)
        else {
            return refused(format!(
                "{} has no release {version} of `{id}` (a tag v{version} or {id}-v{version})",
                source.repo
            ));
        };
        Ok(release.commit.to_string())
    }
}

/// What a package says at `commit`, when it is the one asked for.
pub(crate) fn loaded(
    id: &str,
    source: &Source,
    want: &Want,
    commit: String,
    manifest: &Manifest,
) -> Result<Loaded> {
    if manifest.id != id {
        return refused(format!(
            "`{id}` was asked for from {}, which holds `{}`",
            source.repo, manifest.id
        ));
    }
    if matches!(want, Want::AtLeast(v) if *v != manifest.version) {
        return refused(format!(
            "the release of `{id}` says it is version {} in its {MANIFEST_FILE}",
            manifest.version
        ));
    }
    Ok(Loaded {
        version: manifest.version.clone(),
        commit,
        dependencies: manifest.dependencies.clone(),
    })
}

impl Catalog for Fetcher<'_, '_> {
    fn load(&mut self, id: &str, source: &Source, want: &Want) -> Result<Loaded> {
        let commit = self.commit_for(id, source, want)?;
        let snapshot = self.read(source, &commit)?;
        loaded(id, source, want, commit, &snapshot.manifest)
    }
}
