//! What an add, a remove, an update or a restore would do. Nothing in the
//! project changes here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::virtual_fs;
use git2::{ObjectType, Oid};
use pulsar_plugins::ProjectPlugins;
use semver::Version;
use sha2::{Digest, Sha256};

use crate::code::PluginListing;
use crate::collisions::check_collisions;
use crate::fetch::{releases, releases_of, Fetcher, Release};
use crate::git;
use crate::id::{check_folder, check_package_id, GitHubRepo};
use crate::local;
use crate::lock::{Lock, LockedPackage};
use crate::manifest::Manifest;
use crate::preview::check_plugin_names;
use crate::project::{self, disk_error, Asked, Entries, Entry, Files};
use crate::registry;
use crate::resolve::{compatible, resolve_with, Chosen, Local, Requirement, Source, Want};
use crate::snapshot::{hex, join, Origin, Snapshot};
use crate::store;
use crate::uses;
use crate::{refused, Context, Error, Result};

/// How many older versions are read to find one the engine is new enough for.
pub(crate) const MAX_OLDER_TRIED: usize = 8;

/// What to add.
#[derive(Clone, Debug, Default)]
pub struct AddRequest {
    /// `owner/repository` or its https://github.com address.
    pub github: String,
    pub folder: Option<String>,
    /// The newest release without one.
    pub version: Option<String>,
    /// A commit, instead of a version.
    pub rev: Option<String>,
    /// Which package, for a repository that holds several.
    pub id: Option<String>,
}

/// One package that is added, changes or goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    /// `version (commit)` now; `None` when it is new.
    pub from: Option<String>,
    /// `None` when it goes.
    pub to: Option<String>,
}

/// A package an operation would bring into the project, for a person to look
/// at before it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    pub id: String,
    pub name: String,
    pub version: String,
    /// `owner/repository`, and the folder in it.
    pub source: String,
    /// The commit its files are from, which `Pulsar.lock` will name.
    pub commit: String,
    pub license: String,
    pub description: String,
    pub bytes: u64,
    /// The packages it needs.
    pub requires: Vec<String>,
    /// Every file and its size. Empty when the files are in the project's
    /// store already.
    pub files: Vec<(String, u64)>,
    /// The names of its plugins: native code, built only once the person has
    /// allowed it. Empty for a content package.
    pub plugins: Vec<String>,
}

/// What an operation would do. Nothing in the project has changed yet.
///
/// Planned and applied in different tasks, so it can be sent between threads.
#[derive(Debug)]
pub struct Plan {
    pub(crate) project: PathBuf,
    pub(crate) before: Files,
    pub(crate) descriptor: String,
    pub(crate) lock: Lock,
    pub(crate) snapshots: BTreeMap<String, Arc<Snapshot>>,
    pub changes: Vec<Change>,
    /// The size of the files that will be written into the project.
    pub download_bytes: u64,
    /// Engine plugins the content needs and the project has turned off.
    pub turn_on: Vec<String>,
    pub notes: Vec<String>,
    /// For a removal: the project's files that use what goes, as
    /// `<package id>: <file>`.
    pub used_by: Vec<String>,
    /// The list above is known to miss something.
    pub used_by_incomplete: bool,
    /// The folder of a `path` package that goes to the project's trash.
    pub(crate) retire: Option<String>,
    /// For a return to the published version: the files of that folder the
    /// published package does not have as they are.
    pub lost: Vec<String>,
}

/// What a plan carries beside the new set of packages.
#[derive(Default)]
struct Extra {
    notes: Vec<String>,
    retire: Option<String>,
}

impl From<Vec<String>> for Extra {
    fn from(notes: Vec<String>) -> Self {
        Self {
            notes,
            retire: None,
        }
    }
}

impl Plan {
    /// A change of the two files that downloads nothing.
    pub(crate) fn of_files(project: &Path, before: Files, descriptor: String, lock: Lock) -> Self {
        Self {
            project: project.to_path_buf(),
            before,
            descriptor,
            lock,
            snapshots: BTreeMap::new(),
            changes: Vec::new(),
            download_bytes: 0,
            turn_on: Vec::new(),
            notes: Vec::new(),
            used_by: Vec::new(),
            used_by_incomplete: false,
            retire: None,
            lost: Vec::new(),
        }
    }

    pub fn lock(&self) -> &Lock {
        &self.lock
    }

    /// Also turn on, in `[plugins]` of `Pulsar.toml`, the engine plugins in
    /// [`Plan::turn_on`]. Only when the person asked for it: it changes what
    /// the project is built from.
    pub fn turn_on_plugins(&mut self) -> Result<()> {
        self.descriptor = project::switch_plugins(&self.descriptor, &self.turn_on, true)?;
        Ok(())
    }

    /// The packages that are added or change version, with what each brings.
    pub fn incoming(&self) -> Vec<Incoming> {
        self.changes
            .iter()
            .filter(|change| change.to.is_some())
            .filter_map(|change| self.brought(&change.id))
            .collect()
    }

    /// The packages whose files are not in the project's store and will be
    /// written there, changed or not: a restore downloads what the lock
    /// already names, so [`Plan::changes`] says nothing about it.
    pub fn downloads(&self) -> Vec<Incoming> {
        self.snapshots
            .iter()
            .filter(|(_, snapshot)| matches!(snapshot.origin, Origin::Git { .. }))
            .filter_map(|(id, _)| self.brought(id))
            .collect()
    }

    fn brought(&self, id: &str) -> Option<Incoming> {
        let locked = self.lock.get(id)?;
        let snapshot = self.snapshots.get(id)?;
        let files = match &snapshot.origin {
            Origin::Git { blobs, .. } => blobs.iter().map(|b| (b.path.clone(), b.size)).collect(),
            Origin::Store => Vec::new(),
        };
        let source = match &locked.folder {
            Some(folder) => format!("{}/{folder}", locked.github),
            None => locked.github.clone(),
        };
        Some(Incoming {
            id: locked.id.clone(),
            name: snapshot.manifest.name.clone(),
            version: locked.version.clone(),
            source,
            commit: locked.commit.clone(),
            license: snapshot.manifest.license.clone(),
            description: snapshot.manifest.description.clone(),
            bytes: locked.bytes,
            requires: locked.requires.clone(),
            files,
            plugins: snapshot.plugins.iter().map(|p| p.name.clone()).collect(),
        })
    }
}

pub(crate) fn roots(fetcher: &mut Fetcher<'_, '_>, entries: &Entries) -> Result<Vec<Requirement>> {
    entries
        .iter()
        .map(|(id, entry)| -> Result<Requirement> {
            let want = match &entry.asked {
                Asked::Version(version) => Want::AtLeast(version.clone()),
                Asked::Rev(rev) => Want::Commit(fetcher.commit_of(Some(id), &entry.source, rev)?),
            };
            Ok(Requirement {
                id: id.clone(),
                source: entry.source.clone(),
                want,
            })
        })
        .collect()
}

/// The `path` packages of `descriptor`, as their files say.
pub(crate) fn locals_of(project: &Path, descriptor: &str) -> Result<Vec<(Local, String)>> {
    project::local_entries(descriptor)?
        .into_iter()
        .map(|(id, path)| -> Result<(Local, String)> {
            let (manifest, _) = local::read(project, &id, &path)?;
            Ok((
                Local {
                    id,
                    version: manifest.version,
                    dependencies: manifest.dependencies,
                },
                path,
            ))
        })
        .collect()
}

fn needs_of(local: &Local) -> Vec<String> {
    let needs: BTreeSet<&str> = local.dependencies.iter().map(|d| d.id.as_str()).collect();
    needs.into_iter().map(str::to_owned).collect()
}

pub(crate) fn local_lock(local: &Local, path: &str) -> LockedPackage {
    LockedPackage::local(
        local.id.clone(),
        local.version.to_string(),
        path.to_owned(),
        needs_of(local),
    )
}

fn choose(
    fetcher: &mut Fetcher<'_, '_>,
    entries: &Entries,
    locals: &[(Local, String)],
) -> Result<BTreeMap<String, Chosen>> {
    let roots = roots(fetcher, entries)?;
    let locals: Vec<Local> = locals.iter().map(|(local, _)| local.clone()).collect();
    resolve_with(&roots, &locals, fetcher)
}

/// A package that needs a newer engine than the running one is not installed.
fn check_engine(
    id: &str,
    version: impl std::fmt::Display,
    manifest: &Manifest,
    running: &Version,
) -> Result<()> {
    match &manifest.engine {
        Some(engine) if engine > running => refused(format!(
            "`{id}` {version} needs engine {engine} or later, and this is {running}"
        )),
        _ => Ok(()),
    }
}

/// What to say when the release tag of a locked package no longer names its
/// commit. The lock's commit is installed either way, so this never fails a
/// restore: without the network there is nothing to say.
fn tag_note(fetcher: &mut Fetcher<'_, '_>, package: &LockedPackage) -> Result<Option<String>> {
    let repo = GitHubRepo::parse(&package.github)?;
    let tags = match fetcher.tags(&repo) {
        Ok(tags) => tags,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => return Ok(None),
    };
    let Ok(version) = Version::parse(&package.version) else {
        return Ok(None);
    };
    let releases = releases(tags);
    let now = releases_of(&releases, Some(&package.id))
        .into_iter()
        .find(|release| release.version == version)
        .map(|release| release.commit.to_string());
    let locked = &package.commit[..12];
    Ok(match now {
        Some(commit) if commit == package.commit => None,
        Some(commit) => Some(format!(
            "the tag of `{}` {version} now names another commit ({}): the locked one ({locked}) is used",
            package.id,
            &commit[..12]
        )),
        None => Some(format!(
            "`{}` {version} no longer has a tag: the locked commit ({locked}) is used",
            package.id
        )),
    })
}

/// The set `chosen` as a plan: checked against the engine and the project.
fn finish(
    mut fetcher: Fetcher<'_, '_>,
    before: Files,
    entries: &Entries,
    chosen: BTreeMap<String, Chosen>,
    locals: &[(Local, String)],
    extra: impl Into<Extra>,
) -> Result<Plan> {
    let ctx = fetcher.ctx;
    let project = fetcher.project;
    let old = before.lock_or_empty();
    let mut packages = Vec::new();
    let mut snapshots = BTreeMap::new();
    for (id, chosen) in &chosen {
        let snapshot = fetcher.read(&chosen.source, &chosen.commit)?;
        check_engine(id, &chosen.version, &snapshot.manifest, &ctx.engine)?;
        packages.push(LockedPackage {
            id: id.clone(),
            version: chosen.version.to_string(),
            github: chosen.source.repo.to_string(),
            folder: chosen.source.folder.clone(),
            path: None,
            commit: chosen.commit.clone(),
            sha256: snapshot.sha256.clone(),
            bytes: snapshot.bytes,
            requires: chosen.requires.clone(),
            crates: old.crates_of(id, &snapshot.sha256),
        });
        snapshots.insert(id.clone(), snapshot);
    }
    packages.extend(locals.iter().map(|(local, path)| local_lock(local, path)));
    let lock = Lock::new(packages);
    plan_of(ctx, project, before, entries, lock, snapshots, extra.into())
}

fn plan_of(
    ctx: &Context<'_>,
    project: &Path,
    before: Files,
    entries: &Entries,
    lock: Lock,
    snapshots: BTreeMap<String, Arc<Snapshot>>,
    extra: Extra,
) -> Result<Plan> {
    if lock
        .packages
        .iter()
        .fold(0u64, |sum, p| sum.saturating_add(p.bytes))
        > ctx.limits.project_bytes
    {
        return refused("together the packages are larger than a project may hold");
    }
    check_collisions(project, &snapshots, extra.retire.as_deref())?;
    let plugins: Vec<PluginListing> = snapshots
        .values()
        .flat_map(|s| s.plugins.iter().cloned())
        .collect();
    check_plugin_names(project, &plugins)?;
    let mut notes = extra.notes;
    for (id, _) in snapshots.iter().filter(|(_, s)| !s.plugins.is_empty()) {
        notes.push(format!(
            "`{id}` has native code: it is not built until it is allowed (`pulsar allow {id}`)"
        ));
    }

    let changes = changes(&before.lock_or_empty(), &lock);

    let off = ProjectPlugins::from_project_file(Some(&before.descriptor))
        .map_err(|error| Error::Refused(error.to_string()))?;
    let turn_on: BTreeSet<String> = snapshots
        .values()
        .flat_map(|s| s.manifest.requires.iter())
        .filter(|plugin| off.listed.get(*plugin) == Some(&false))
        .cloned()
        .collect();

    let download_bytes = snapshots
        .values()
        .filter(|s| matches!(s.origin, Origin::Git { .. }))
        .map(|s| s.bytes)
        .sum();
    Ok(Plan {
        project: project.to_path_buf(),
        descriptor: project::rewrite(&before.descriptor, entries)?,
        before,
        lock,
        snapshots,
        changes,
        download_bytes,
        turn_on: turn_on.into_iter().collect(),
        notes,
        used_by: Vec::new(),
        used_by_incomplete: false,
        retire: extra.retire,
        lost: Vec::new(),
    })
}

/// What differs between two locks.
pub(crate) fn changes(old: &Lock, new: &Lock) -> Vec<Change> {
    let describe = |p: &LockedPackage| match &p.path {
        Some(path) => format!("{} ({path})", p.version),
        None => format!("{} ({})", p.version, &p.commit[..12]),
    };
    let ids: BTreeSet<&str> = old
        .packages
        .iter()
        .chain(&new.packages)
        .map(|p| p.id.as_str())
        .collect();
    ids.into_iter()
        .filter_map(|id| {
            let from = old.get(id).map(describe);
            let to = new.get(id).map(describe);
            (from != to).then(|| Change {
                id: id.to_owned(),
                from,
                to,
            })
        })
        .collect()
}

pub(crate) fn check_project(project: &Path) -> Result<()> {
    if virtual_fs::is_remote() {
        return refused("the packages of a project on a server cannot be changed yet");
    }
    store::check_no_links(project)?;
    store::check_written_files(project)
}

/// The releases `request` can mean, newest first. At least one. A `withdrawn`
/// one only when asked for by its version.
pub(crate) fn release_candidates<'a>(
    releases: &'a [Release],
    source: &Source,
    request: &AddRequest,
    withdrawn: &[Version],
) -> Result<Vec<&'a Release>> {
    let mut id = request.id.clone();
    let named: BTreeSet<&str> = releases.iter().filter_map(|r| r.id.as_deref()).collect();
    let plain = releases.iter().any(|r| r.id.is_none());
    if id.is_none() && !(plain && (source.folder.is_none() || named.is_empty())) {
        match named.iter().collect::<Vec<_>>().as_slice() {
            [only] => id = Some((**only).to_owned()),
            [] => {}
            _ => {
                return refused(format!(
                    "{} releases several packages: name one ({})",
                    source.repo,
                    named.iter().copied().collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
    let wanted = match &request.version {
        Some(text) => Some(crate::manifest::version(text, "the version")?),
        None => None,
    };
    let mut candidates = releases_of(releases, id.as_deref());
    candidates.retain(|r| match &wanted {
        Some(version) => r.version == *version,
        None => r.version.pre.is_empty() && !withdrawn.contains(&r.version),
    });
    if candidates.is_empty() {
        return refused(format!(
            "{} has no such release. Releases are tags like v1.0.0; a commit can be added with --rev",
            source.repo
        ));
    }
    Ok(candidates)
}

/// The package and version `request` means: the one it names, or the newest
/// release this engine is new enough for.
pub(crate) fn newest_release(
    fetcher: &mut Fetcher<'_, '_>,
    source: &Source,
    request: &AddRequest,
    notes: &mut Vec<String>,
    read: &mut dyn FnMut(&mut Fetcher<'_, '_>, &Source, &str) -> Result<Arc<Snapshot>>,
) -> Result<(String, Asked)> {
    let ctx = fetcher.ctx;
    let releases = releases(fetcher.tags(&source.repo)?);
    let withdrawn = registry::listed(ctx).withdrawn(source);
    let candidates = release_candidates(&releases, source, request, &withdrawn)?;
    if request.version.is_some() {
        if let Some(release) = candidates.iter().find(|r| withdrawn.contains(&r.version)) {
            notes.push(format!("{} was withdrawn", release.version));
        }
    }
    let mut fitting = None;
    let mut newer_engine = None;
    for release in candidates.into_iter().take(MAX_OLDER_TRIED) {
        let snapshot = read(fetcher, source, &release.commit.to_string())?;
        let manifest = &snapshot.manifest;
        match &manifest.engine {
            Some(engine) if *engine > ctx.engine => {
                newer_engine.get_or_insert((manifest.version.clone(), engine.clone()));
            }
            _ => {
                fitting = Some((manifest.id.clone(), manifest.version.clone()));
                break;
            }
        }
    }
    if let Some((version, engine)) = &newer_engine {
        let Some((_, older)) = &fitting else {
            return refused(format!(
                "{version} needs engine {engine} or later, and this is {}",
                ctx.engine
            ));
        };
        notes.push(format!(
            "{version} needs engine {engine}; {older} is the newest that works with {}",
            ctx.engine
        ));
    }
    let Some((found, version)) = fitting else {
        return refused(format!("{} has no release for this engine", source.repo));
    };
    Ok((found, Asked::Version(version)))
}

/// Adds a content package. One with plugins is refused: adding it takes a
/// caller that shows a person its code, [`plan_add_with_code`].
pub fn plan_add(ctx: &Context<'_>, project: &Path, request: &AddRequest) -> Result<Plan> {
    let plan = plan_add_with_code(ctx, project, request)?;
    let with_plugins = plan
        .changes
        .iter()
        .filter(|change| change.from.is_none())
        .find(|change| {
            let snapshot = plan.snapshots.get(&change.id);
            snapshot.is_some_and(|s| !s.plugins.is_empty())
        })
        .map(|change| change.id.clone());
    if let Some(id) = with_plugins {
        return refused(format!(
            "`{id}` has plugins: native code that runs with your rights. Add it with \
             `pulsar add --with-code`"
        ));
    }
    Ok(plan)
}

/// [`plan_add`] for a package that may have plugins. Applying the plan writes
/// their source into the project's store and allows nothing: it is not built
/// until `pulsar_project::package_plugins` has a permission for it.
pub fn plan_add_with_code(ctx: &Context<'_>, project: &Path, request: &AddRequest) -> Result<Plan> {
    check_project(project)?;
    let before = Files::read(project)?;
    let mut entries = before.entries()?;
    let source = Source {
        repo: GitHubRepo::parse(&request.github)?,
        folder: request.folder.clone(),
    };
    if let Some(folder) = &source.folder {
        check_folder(folder)?;
    }
    if let Some(id) = &request.id {
        check_package_id(id)?;
    }
    let mut fetcher = Fetcher::new(ctx, project, before.lock_or_empty());
    let mut notes = Vec::new();

    let (id, asked) = if let Some(rev) = &request.rev {
        if request.version.is_some() {
            return refused("give a version or a commit, not both");
        }
        let rev = rev.to_ascii_lowercase();
        let commit = fetcher.commit_of(request.id.as_deref(), &source, &rev)?;
        let snapshot = fetcher.read(&source, &commit)?;
        (snapshot.manifest.id.clone(), Asked::Rev(commit))
    } else {
        let read = &mut |fetcher: &mut Fetcher<'_, '_>, source: &Source, commit: &str| {
            fetcher.read(source, commit)
        };
        newest_release(&mut fetcher, &source, request, &mut notes, read)?
    };

    if request.id.as_ref().is_some_and(|wanted| *wanted != id) {
        return refused(format!("{} holds `{id}`", source.repo));
    }
    let locals = locals_of(project, &before.descriptor)?;
    if locals.iter().any(|(local, _)| local.id == id)
        || entries
            .get(&id)
            .is_some_and(|old| !old.source.same(&source))
    {
        return refused(format!(
            "the project already has `{id}` from somewhere else: remove it first"
        ));
    }
    let asked_version = match (&request.version, &asked) {
        (Some(_), Asked::Version(version)) => Some(version.clone()),
        _ => None,
    };
    entries.insert(id.clone(), Entry { source, asked });
    let chosen = choose(&mut fetcher, &entries, &locals)?;
    // A version asked for by name can be overruled by what another package
    // needs: say so.
    if let Some((asked, used)) = asked_version.zip(chosen.get(&id)) {
        if used.version != asked {
            notes.push(format!(
                "`{id}` is used at {}, not {asked}: another package needs that",
                used.version
            ));
        }
    }
    finish(fetcher, before, &entries, chosen, &locals, notes)
}

pub fn plan_remove(ctx: &Context<'_>, project: &Path, id: &str) -> Result<Plan> {
    check_project(project)?;
    let mut before = Files::read(project)?;
    let mut entries = before.entries()?;
    let old = before.lock_or_empty();
    // The descriptor without the `path` entry; `before` keeps the file as it
    // is, to tell whether it changes before this is applied.
    let mut without = None;
    let mut notes = Vec::new();
    if project::local_entries(&before.descriptor)?.contains_key(id) {
        without = Some(project::remove_entry(&before.descriptor, id)?);
        notes.push(format!("the folder of `{id}` stays in the project"));
    }
    // The other `path` packages only: the folder of the one that goes may be
    // deleted or broken, which is a reason to remove it.
    let locals = locals_of(project, without.as_deref().unwrap_or(&before.descriptor))?;
    if without.is_none() && entries.remove(id).is_none() {
        let by: Vec<&str> = old
            .packages
            .iter()
            .filter(|p| p.requires.iter().any(|r| r == id))
            .map(|p| p.id.as_str())
            .collect();
        return if by.is_empty() {
            refused(format!("the project has no package `{id}`"))
        } else {
            refused(format!(
                "`{id}` is there because {} needs it",
                by.join(", ")
            ))
        };
    }
    let mut fetcher = Fetcher::new(ctx, project, old.clone());
    loop {
        let chosen = choose(&mut fetcher, &entries, &locals)?;
        // Removing one package never takes another back to an older version:
        // the project's assets may have been saved with the newer one.
        let lowered = chosen.iter().find_map(|(other, chosen)| {
            let locked = old.get(other)?;
            let version = Version::parse(&locked.version).ok()?;
            (chosen.version < version).then(|| (other.clone(), version, chosen.source.clone()))
        });
        let Some((other, version, source)) = lowered else {
            if chosen.contains_key(id) {
                notes.push(format!("`{id}` stays: another package needs it"));
            }
            let ctx = fetcher.ctx;
            let file = before.clone();
            if let Some(without) = without {
                before.descriptor = without;
            }
            let mut plan = finish(fetcher, before, &entries, chosen, &locals, notes)?;
            plan.before = file;
            let going: Vec<&LockedPackage> = old
                .packages
                .iter()
                .filter(|p| plan.lock.get(&p.id).is_none())
                .collect();
            let uses = uses::find(ctx, project, &going)?;
            plan.used_by = uses.files;
            plan.used_by_incomplete = uses.incomplete;
            return Ok(plan);
        };
        notes.push(format!(
            "`{other}` is now listed at {version}, the version the project uses"
        ));
        entries.insert(
            other,
            Entry {
                source,
                asked: Asked::Version(version),
            },
        );
    }
}

/// The version the project has of `name`, which is at least the one it asks
/// for.
fn current_version(lock: &Lock, name: &str, asked: &Version) -> Version {
    lock.get(name)
        .and_then(|p| Version::parse(&p.version).ok())
        .filter(|v| v > asked)
        .unwrap_or_else(|| asked.clone())
}

/// The releases of `name` that `current` can move to, newest first.
fn newer<'a>(
    releases: &'a [Release],
    name: &str,
    current: &'a Version,
    withdrawn: &'a [Version],
) -> impl Iterator<Item = &'a Release> {
    releases_of(releases, Some(name))
        .into_iter()
        .filter(move |r| {
            r.version > *current
                && !withdrawn.contains(&r.version)
                && compatible(current, &r.version)
                && (r.version.pre.is_empty() || !current.pre.is_empty())
        })
}

/// The newest release each listed package has that is newer than the
/// project's, by the tags alone: nothing is downloaded. Whether this engine is
/// new enough for it is found out by [`plan_update`].
pub fn available_updates(ctx: &Context<'_>, project: &Path) -> Result<BTreeMap<String, String>> {
    let before = Files::read(project)?;
    let lock = before.lock_or_empty();
    let mut fetcher = Fetcher::new(ctx, project, lock.clone());
    let mut found = BTreeMap::new();
    let listed = registry::listed(ctx);
    for (name, entry) in &before.entries()? {
        let Asked::Version(asked) = &entry.asked else {
            continue;
        };
        ctx.checkpoint()?;
        let current = current_version(&lock, name, asked);
        let releases = releases(fetcher.tags(&entry.source.repo)?);
        let withdrawn = listed.withdrawn(&entry.source);
        if let Some(release) = newer(&releases, name, &current, &withdrawn).next() {
            found.insert(name.clone(), release.version.to_string());
        };
    }
    Ok(found)
}

/// The newest release each listed package can move to without a new major
/// version. All of them without an `id`.
pub fn plan_update(ctx: &Context<'_>, project: &Path, id: Option<&str>) -> Result<Plan> {
    check_project(project)?;
    let before = Files::read(project)?;
    let mut entries = before.entries()?;
    let old = before.lock_or_empty();
    let locals = locals_of(project, &before.descriptor)?;
    if let Some(id) = id {
        if locals.iter().any(|(local, _)| local.id == id) {
            return refused(format!("`{id}` is in the project: edit it there"));
        }
        match entries.get(id).map(|e| &e.asked) {
            None => return refused(format!("`{id}` is not listed in Pulsar.toml")),
            Some(Asked::Rev(_)) => return refused(format!("`{id}` is pinned to a commit")),
            Some(Asked::Version(_)) => {}
        }
    }
    let mut fetcher = Fetcher::new(ctx, project, old.clone());
    let mut notes = Vec::new();
    let listed = registry::listed(ctx);
    for (name, entry) in &mut entries {
        let Asked::Version(asked) = &entry.asked else {
            continue;
        };
        if id.is_some_and(|id| id != name) {
            continue;
        }
        let current = current_version(&old, name, asked);
        let releases = releases(fetcher.tags(&entry.source.repo)?);
        let withdrawn = listed.withdrawn(&entry.source);
        for release in newer(&releases, name, &current, &withdrawn).take(MAX_OLDER_TRIED) {
            let snapshot = fetcher.read(&entry.source, &release.commit.to_string())?;
            match &snapshot.manifest.engine {
                Some(engine) if *engine > ctx.engine => notes.push(format!(
                    "`{name}` {} needs engine {engine}",
                    release.version
                )),
                _ => {
                    entry.asked = Asked::Version(release.version.clone());
                    break;
                }
            }
        }
    }
    let chosen = choose(&mut fetcher, &entries, &locals)?;
    finish(fetcher, before, &entries, chosen, &locals, notes)
}

/// Whether `lock` is what `entries` asks for, as far as the two files tell.
pub(crate) fn agreement(
    entries: &Entries,
    locals: &BTreeMap<String, String>,
    lock: &Lock,
) -> std::result::Result<(), String> {
    for (id, path) in locals {
        if lock.get(id).and_then(|p| p.path.as_ref()) != Some(path) {
            return Err(format!("`{id}` is not locked at `{path}`"));
        }
    }
    if let Some(gone) = lock
        .packages
        .iter()
        .find(|p| p.path.is_some() && !locals.contains_key(&p.id))
    {
        return Err(format!("`{}` is locked and not listed", gone.id));
    }
    for (id, entry) in entries {
        let Some(locked) = lock.get(id) else {
            return Err(format!("`{id}` is not locked"));
        };
        let same_source = GitHubRepo::parse(&locked.github)
            .is_ok_and(|repo| repo.same(&entry.source.repo))
            && locked.folder == entry.source.folder;
        let fits = match &entry.asked {
            Asked::Rev(rev) => locked.commit.starts_with(rev),
            Asked::Version(asked) => {
                Version::parse(&locked.version).is_ok_and(|v| v >= *asked && compatible(&v, asked))
            }
        };
        if !same_source || !fits {
            return Err(format!("`{id}` is locked as something else than is asked"));
        }
    }
    let mut reached = BTreeSet::new();
    let mut next: Vec<&str> = entries
        .keys()
        .chain(locals.keys())
        .map(String::as_str)
        .collect();
    while let Some(id) = next.pop() {
        if !reached.insert(id) {
            continue;
        }
        let Some(locked) = lock.get(id) else {
            return Err(format!("`{id}` is needed and not locked"));
        };
        next.extend(locked.requires.iter().map(String::as_str));
    }
    match lock
        .packages
        .iter()
        .find(|p| !reached.contains(p.id.as_str()))
    {
        Some(extra) => Err(format!("`{}` is locked and nothing needs it", extra.id)),
        None => Ok(()),
    }
}

/// What the lock names, fetched where it is missing. When the two files
/// disagree, `locked` fails; otherwise they are brought to agree again.
pub fn plan_restore(ctx: &Context<'_>, project: &Path, locked: bool) -> Result<Plan> {
    check_project(project)?;
    let before = Files::read(project)?;
    let entries = before.entries()?;
    let listed = project::local_entries(&before.descriptor)?;
    let locals = locals_of(project, &before.descriptor)?;
    let lock = match &before.lock {
        Some(text) => Lock::parse(text),
        None => Ok(Lock::new(Vec::new())),
    };
    let agreed = match &lock {
        Ok(lock) => agreement(&entries, &listed, lock).and_then(|()| {
            // What a `path` package says of itself may have been edited.
            match locals
                .iter()
                .find(|(local, path)| lock.get(&local.id) != Some(&local_lock(local, path)))
            {
                Some((local, _)) => Err(format!("`{}` changed", local.id)),
                None => Ok(()),
            }
        }),
        Err(error) => Err(error.to_string()),
    };
    if let Err(why) = agreed {
        if locked {
            return Err(Error::Disagree(why));
        }
        let mut fetcher = Fetcher::new(ctx, project, before.lock_or_empty());
        let chosen = choose(&mut fetcher, &entries, &locals)?;
        return finish(fetcher, before, &entries, chosen, &locals, vec![why]);
    }
    let lock = lock?;
    let mut fetcher = Fetcher::new(ctx, project, lock.clone());
    let mut snapshots = BTreeMap::new();
    let mut notes = Vec::new();
    for package in lock.packages.iter().filter(|p| p.path.is_none()) {
        let source = Source {
            repo: GitHubRepo::parse(&package.github)?,
            folder: package.folder.clone(),
        };
        let snapshot = fetcher.read(&source, &package.commit)?;
        let manifest = &snapshot.manifest;
        let needs: BTreeSet<&str> = manifest
            .dependencies
            .iter()
            .map(|d| d.id.as_str())
            .collect();
        let locked_needs: BTreeSet<&str> = package.requires.iter().map(String::as_str).collect();
        let satisfied = manifest.dependencies.iter().all(|d| match &d.want {
            Want::AtLeast(v) => lock.get(&d.id).is_some_and(|p| {
                Version::parse(&p.version).is_ok_and(|have| have >= *v && compatible(&have, v))
            }),
            Want::Commit(_) => false,
        });
        // A dependency the project does not list comes from where its asker
        // says, not from wherever the lock says.
        let moved = manifest.dependencies.iter().any(|d| {
            !entries.contains_key(&d.id)
                && !listed.contains_key(&d.id)
                && lock.get(&d.id).is_some_and(|p| {
                    let same_repo =
                        GitHubRepo::parse(&p.github).is_ok_and(|repo| repo.same(&d.source.repo));
                    !same_repo || p.folder != d.source.folder
                })
        });
        if manifest.id != package.id
            || manifest.version.to_string() != package.version
            || snapshot.bytes != package.bytes
            || moved
            || needs != locked_needs
            || !satisfied
        {
            return refused(format!(
                "Pulsar.lock does not say what `{}` says about itself. Delete it and run `pulsar restore`",
                package.id
            ));
        }
        check_engine(&package.id, &package.version, manifest, &ctx.engine)?;
        // Only for what has to be downloaded, so that a restore of what is
        // here already still asks nothing of the network. A package listed at
        // a commit follows no tag.
        let downloads = matches!(snapshot.origin, Origin::Git { .. });
        let pinned = matches!(
            entries.get(&package.id).map(|entry| &entry.asked),
            Some(Asked::Rev(_))
        );
        if downloads && !pinned {
            notes.extend(tag_note(&mut fetcher, package)?);
        }
        snapshots.insert(package.id.clone(), snapshot);
    }
    plan_of(
        ctx,
        project,
        before,
        &entries,
        lock,
        snapshots,
        notes.into(),
    )
}

/// Use the published package again in place of the copy `id` that was made to
/// be edited ([`crate::edit_in_project`]). [`Plan::lost`] names what the copy
/// has that the published one does not; applying moves its folder to the
/// project's trash.
pub fn plan_return(ctx: &Context<'_>, project: &Path, id: &str) -> Result<Plan> {
    check_project(project)?;
    let file = Files::read(project)?;
    let Some(path) = project::local_entries(&file.descriptor)?.remove(id) else {
        return refused(format!("`{id}` is not a package in the project"));
    };
    let Some(published) = project::published(&file.descriptor, id)? else {
        return refused(format!(
            "`{id}` was not copied from a published package: there is nothing to return to"
        ));
    };
    let mut before = file.clone();
    before.descriptor = project::remove_entry(&file.descriptor, id)?;
    let old = file.lock_or_empty();
    let mut entries = before.entries()?;
    // One that another package brought in stays that way while it still does.
    let needed = old
        .packages
        .iter()
        .any(|p| p.id != id && p.requires.iter().any(|r| r == id));
    if published.listed || !needed {
        entries.insert(id.to_owned(), published.entry);
    }
    let locals = locals_of(project, &before.descriptor)?;
    check_retired(project, id, &path, &locals)?;
    let mut fetcher = Fetcher::new(ctx, project, old);
    let chosen = choose(&mut fetcher, &entries, &locals)?;
    let Some(now) = chosen.get(id) else {
        return refused(format!("nothing brings `{id}` in any more"));
    };
    let mut notes = Vec::new();
    if now.commit != published.commit {
        notes.push(format!(
            "`{id}` {} is not the commit that was copied ({}): it is {}",
            now.version,
            &published.commit[..12],
            &now.commit[..12]
        ));
    }
    let extra = Extra {
        notes,
        retire: Some(path.clone()),
    };
    let mut plan = finish(fetcher, before, &entries, chosen, &locals, extra)?;
    plan.before = file;
    let Some(snapshot) = plan.snapshots.get(id) else {
        return refused(format!("`{id}` was not read"));
    };
    plan.lost = lost_files(ctx, project, &path, snapshot)?;
    Ok(plan)
}

/// Returning moves a whole folder to the trash, and `Pulsar.toml`, which a
/// person or a clone can have written anything into, is what names it. So it
/// has to be the folder of this package, reached through no link, with no
/// other package inside.
fn check_retired(project: &Path, id: &str, path: &str, others: &[(Local, String)]) -> Result<()> {
    local::check_no_links(project, path)?;
    let folder = join(project, path);
    if !virtual_fs::exists(&folder).map_err(|e| disk_error(&folder, e))? {
        return Ok(());
    }
    local::read(project, id, path)?;
    let inside = format!("{path}/");
    if let Some((other, at)) = others.iter().find(|(_, at)| at.starts_with(&inside)) {
        return refused(format!(
            "`{}` is inside `{path}`, at `{at}`: move it first",
            other.id
        ));
    }
    Ok(())
}

/// The files below `<project>/<path>` that `published` does not hold byte for
/// byte, as project paths. A file only the published package has comes back,
/// so it is not one.
fn lost_files(
    ctx: &Context<'_>,
    project: &Path,
    path: &str,
    published: &Snapshot,
) -> Result<Vec<String>> {
    let folder = join(project, path);
    if !virtual_fs::is_dir(&folder) {
        return Ok(Vec::new());
    }
    let Origin::Git { blobs, .. } = &published.origin else {
        return refused("the published package was not read from its repository: try again");
    };
    let blobs: BTreeMap<&str, &git::Blob> = blobs.iter().map(|b| (b.path.as_str(), b)).collect();
    let mut lost = Vec::new();
    for (name, size, _) in store::files(&folder, ctx.limits.files)? {
        ctx.checkpoint()?;
        // A repository its author made here is not a file of the package.
        if name.split('/').next() == Some(".git") {
            continue;
        }
        let blob = blobs.get(name.as_str()).filter(|blob| blob.size == size);
        let same = match blob {
            Some(blob) => {
                let file = join(&folder, &name);
                let data = virtual_fs::read_file(&file).map_err(|e| disk_error(&file, e))?;
                match &blob.lfs {
                    Some(pointer) => hex(Sha256::digest(&data).as_slice()) == pointer.oid,
                    None => Oid::hash_object(ObjectType::Blob, &data).ok() == Some(blob.id),
                }
            }
            None => false,
        };
        if !same {
            lost.push(format!("{path}/{name}"));
        }
    }
    lost.sort();
    Ok(lost)
}
