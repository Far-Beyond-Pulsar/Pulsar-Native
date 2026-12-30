//! What adding a package would bring, plugins included.
//!
//! [`crate::plan_add`] refuses a package with plugins; [`crate::plan_add_with_code`]
//! adds one. This
//! reads one so that a person can be shown what it holds and needs. The result
//! is not a [`crate::Plan`], so nothing can apply it. It downloads over git into
//! the per-user cache, writes nothing into the project and runs nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use engine_fs::virtual_fs;
use git2::Oid;
use pulsar_language::LanguageRegistry;
use pulsar_plugins::{PluginDescriptor, ProjectPlugins, DESCRIPTOR_FILE};
use sha2::{Digest, Sha256};

use crate::code::{self, PluginListing};
use crate::collisions::check_collisions;
use crate::content::{self, CLASS_FILE};
use crate::fetch::{count_read, loaded, Fetcher};
use crate::git;
use crate::id::{check_folder, check_package_id, GitHubRepo};
use crate::lock::{Lock, LockedPackage};
use crate::manifest::{Declared, MANIFEST_FILE};
use crate::plan::{
    changes, check_project, local_lock, locals_of, newest_release, roots, AddRequest, Change,
};
use crate::project::{Asked, Entry, Files};
use crate::resolve::{resolve_with, Catalog, Loaded, Local, Source, Want};
use crate::snapshot::{asset_table, class_id, class_name, hex, Class, Origin, Snapshot};
use crate::{refused, Context, Error, Result};

/// What [`crate::plan_add`] would do if it added plugins.
#[derive(Clone, Debug)]
pub struct Preview {
    pub changes: Vec<Change>,
    /// The `Pulsar.lock` the project would have.
    pub lock: Lock,
    /// Every plugin its packages would bring.
    pub plugins: Vec<PluginListing>,
    /// Engine plugins the packages need and the project has turned off.
    pub turn_on: Vec<String>,
    /// The size of the packages that are new or change.
    pub download_bytes: u64,
    pub notes: Vec<String>,
}

struct Read {
    snapshot: Arc<Snapshot>,
    plugins: Vec<PluginListing>,
}

/// The packages read so far, by repository, folder and commit.
struct Reads<'a, 'b> {
    ctx: &'a Context<'b>,
    pins: Lock,
    /// As [`count_read`] adds it up.
    read_bytes: u64,
    found: BTreeMap<(String, Option<String>, String), Arc<Read>>,
}

impl Reads<'_, '_> {
    fn read(&mut self, source: &Source, commit: &str) -> Result<Arc<Read>> {
        let key = (
            source.repo.to_string().to_ascii_lowercase(),
            source.folder.clone(),
            commit.to_owned(),
        );
        if let Some(read) = self.found.get(&key) {
            return Ok(read.clone());
        }
        let read = Arc::new(read_git(self.ctx, source, commit)?);
        count_read(&mut self.read_bytes, read.snapshot.bytes, self.ctx.limits)?;
        let pin = self.pins.packages.iter().find(|p| {
            p.commit == commit
                && p.folder == source.folder
                && GitHubRepo::parse(&p.github).is_ok_and(|repo| repo.same(&source.repo))
        });
        if let Some(pin) = pin.filter(|pin| pin.sha256 != read.snapshot.sha256) {
            return refused(format!(
                "the files of `{}` at {commit} are not the ones Pulsar.lock records",
                pin.id
            ));
        }
        self.found.insert(key, read.clone());
        Ok(read)
    }
}

/// The hash a Git LFS pointer names, as bytes.
fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .filter_map(|i| u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// The package at `commit`, checked as [`crate::snapshot::inspect`] checks a
/// content package, with plugin folders checked as source. A large file is not
/// downloaded: its pointer names its size and hash.
fn read_git(ctx: &Context<'_>, source: &Source, commit: &str) -> Result<Read> {
    let oid =
        Oid::from_str(commit).map_err(|_| Error::Refused(format!("`{commit}` is not a commit")))?;
    let repository = ctx.remotes.fetch(ctx, &source.repo, oid)?;
    let blobs = git::list(ctx, &repository, oid, source.folder.as_deref())?;
    let by_path: BTreeMap<&str, &git::Blob> = blobs.iter().map(|b| (b.path.as_str(), b)).collect();
    let files: BTreeSet<&str> = by_path.keys().copied().collect();
    content::check_paths(files.iter().copied())?;

    let mut bytes_of = |name: &str| -> Result<Vec<u8>> {
        let missing = || Error::Fetch(format!("`{name}` is missing from the download"));
        let blob = by_path.get(name).ok_or_else(missing)?;
        match &blob.lfs {
            Some(pointer) => {
                ctx.remotes
                    .fetch_lfs(ctx, &source.repo, std::slice::from_ref(pointer))?;
                virtual_fs::read_file(&ctx.remotes.lfs_object(&pointer.oid)).map_err(|_| missing())
            }
            None => repository
                .find_blob(blob.id)
                .map(|blob| blob.content().to_vec())
                .map_err(|_| missing()),
        }
    };

    if !files.contains(MANIFEST_FILE) {
        return refused(format!(
            "there is no {MANIFEST_FILE}: this is not a package"
        ));
    }
    let manifest = String::from_utf8(bytes_of(MANIFEST_FILE)?)
        .map_err(|_| Error::Refused(format!("{MANIFEST_FILE} is not text")))?;
    let declared = Declared::parse(&manifest)?;
    let code = code::read(&declared, &files, &mut bytes_of)?;
    let manifest = declared.manifest;

    let in_code = |path: &str| {
        code.roots.iter().any(|root| {
            path.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    let languages = LanguageRegistry::current();
    let content_prefix = (!manifest.content.is_empty()).then(|| format!("{}/", manifest.content));
    if let Some(prefix) = &content_prefix {
        if !files.iter().any(|f| f.starts_with(prefix.as_str())) {
            return refused(format!(
                "`{}` has no file in its content folder `{}`",
                manifest.id, manifest.content
            ));
        }
    }
    content::check_class_folders(files.iter().copied().filter(|f| !in_code(f)))?;

    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut classes = Vec::new();
    let mut asset_ids = Vec::new();
    for (&file, blob) in &by_path {
        ctx.checkpoint()?;
        // Cargo reads settings, a compiler wrapper among them, from here.
        if !code.plugins.is_empty() && file.split('/').any(|p| p.eq_ignore_ascii_case(".cargo")) {
            return refused(format!("`{file}` changes how Cargo runs"));
        }
        let code_file = in_code(file);
        if code_file {
            content::check_code_name(file)?;
            if blob.lfs.is_some() {
                return refused(format!(
                    "`{file}` is a Git LFS file, and source to build is not"
                ));
            }
        } else {
            content::check_name(file, &languages)?;
        }
        let (size, digest) = match &blob.lfs {
            Some(pointer) => (pointer.size, unhex(&pointer.oid)),
            None => {
                let data = bytes_of(file)?;
                if code_file {
                    content::check_code_start(file, &data)?;
                } else {
                    content::check_start(file, &data)?;
                }
                (data.len() as u64, Sha256::digest(&data).to_vec())
            }
        };
        bytes = bytes.saturating_add(size);
        if bytes > ctx.limits.package_bytes {
            return refused("the package is larger than a package may be");
        }
        hasher.update(file.as_bytes());
        hasher.update([0]);
        hasher.update(size.to_le_bytes());
        hasher.update(&digest);

        let Some(inside) = content_prefix
            .as_deref()
            .and_then(|prefix| file.strip_prefix(prefix))
        else {
            continue;
        };
        let (folder, name) = inside.rsplit_once('/').unwrap_or(("", inside));
        if name.eq_ignore_ascii_case(CLASS_FILE) {
            let Some(id) = class_id(&bytes_of(file)?) else {
                return refused(format!("`{file}` has no `class_id`"));
            };
            classes.push(Class {
                name: class_name(folder.rsplit('/').next().unwrap_or(folder)),
                id,
                file: file.to_owned(),
            });
        }
        if inside.eq_ignore_ascii_case("asset_ids.json") {
            asset_ids = asset_table(&bytes_of(file)?, file)?;
        }
    }
    Ok(Read {
        snapshot: Arc::new(Snapshot {
            manifest,
            origin: Origin::Git {
                repository: repository.path().to_path_buf(),
                blobs: blobs.clone(),
            },
            bytes,
            sha256: hex(hasher.finalize().as_slice()),
            asset_ids,
            classes,
            plugins: code.plugins.clone(),
        }),
        plugins: code.plugins,
    })
}

struct Previewing<'r, 'a, 'b> {
    fetcher: &'r mut Fetcher<'a, 'b>,
    reads: &'r mut Reads<'a, 'b>,
}

impl Catalog for Previewing<'_, '_, '_> {
    fn load(&mut self, id: &str, source: &Source, want: &Want) -> Result<Loaded> {
        let commit = self.fetcher.commit_for(id, source, want)?;
        let read = self.reads.read(source, &commit)?;
        loaded(id, source, want, commit, &read.snapshot.manifest)
    }
}

/// One plugin id and one crate name each, across the packages and the
/// project's `extensions/`: a game links them all.
pub(crate) fn check_plugin_names(project: &Path, plugins: &[PluginListing]) -> Result<()> {
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut crates: BTreeMap<String, String> = BTreeMap::new();
    let extensions = project.join("extensions");
    for entry in virtual_fs::list_dir(&extensions).unwrap_or_default() {
        let folder = extensions.join(&entry.name);
        let shown = format!("extensions/{}", entry.name);
        let descriptor = virtual_fs::read_to_string(&folder.join(DESCRIPTOR_FILE))
            .ok()
            .and_then(|text| PluginDescriptor::parse(&text).ok());
        if let Some(descriptor) = descriptor {
            crates.insert(descriptor.root.replace('-', "_"), shown.clone());
            ids.insert(descriptor.id, shown);
        }
    }
    for plugin in plugins {
        let shown = format!("{}: {}", plugin.package, plugin.folder);
        if let Some(other) = ids.insert(plugin.id.clone(), shown.clone()) {
            return refused(format!(
                "`{shown}` and `{other}` are both the plugin `{}`",
                plugin.id
            ));
        }
    }
    // A crate shared by two plugins of one package is one crate.
    let mut seen = BTreeSet::new();
    for plugin in plugins {
        for krate in &plugin.crates {
            if !seen.insert((&plugin.package, &krate.folder)) {
                continue;
            }
            let shown = format!("{}: {}", plugin.package, krate.folder);
            if let Some(other) = crates.insert(krate.name.replace('-', "_"), shown.clone()) {
                return refused(format!(
                    "`{shown}` and `{other}` both have a crate named `{}`",
                    krate.name
                ));
            }
        }
    }
    Ok(())
}

/// What adding `request` would bring into `project`: the lock it would have and
/// the plugins with what they need. Refuses what adding would refuse for any
/// reason but having plugins.
pub fn preview_add(ctx: &Context<'_>, project: &Path, request: &AddRequest) -> Result<Preview> {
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
    let old = before.lock_or_empty();
    let mut fetcher = Fetcher::new(ctx, project, old.clone());
    let mut reads = Reads {
        ctx,
        pins: old.clone(),
        read_bytes: 0,
        found: BTreeMap::new(),
    };
    let mut notes = Vec::new();

    let (id, asked) = if let Some(rev) = &request.rev {
        if request.version.is_some() {
            return refused("give a version or a commit, not both");
        }
        let rev = rev.to_ascii_lowercase();
        let commit = fetcher.commit_of(request.id.as_deref(), &source, &rev)?;
        let read = reads.read(&source, &commit)?;
        (read.snapshot.manifest.id.clone(), Asked::Rev(commit))
    } else {
        let read = &mut |_: &mut Fetcher<'_, '_>, source: &Source, commit: &str| {
            reads.read(source, commit).map(|read| read.snapshot.clone())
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
    entries.insert(id, Entry { source, asked });

    let roots = roots(&mut fetcher, &entries)?;
    let written: Vec<Local> = locals.iter().map(|(local, _)| local.clone()).collect();
    let chosen = resolve_with(
        &roots,
        &written,
        &mut Previewing {
            fetcher: &mut fetcher,
            reads: &mut reads,
        },
    )?;

    let mut packages = Vec::new();
    let mut snapshots = BTreeMap::new();
    let mut plugins = Vec::new();
    for (id, chosen) in &chosen {
        let read = reads.read(&chosen.source, &chosen.commit)?;
        let manifest = &read.snapshot.manifest;
        if let Some(engine) = manifest.engine.as_ref().filter(|e| **e > ctx.engine) {
            return refused(format!(
                "`{id}` {} needs engine {engine} or later, and this is {}",
                chosen.version, ctx.engine
            ));
        }
        packages.push(LockedPackage {
            id: id.clone(),
            version: chosen.version.to_string(),
            github: chosen.source.repo.to_string(),
            folder: chosen.source.folder.clone(),
            path: None,
            commit: chosen.commit.clone(),
            sha256: read.snapshot.sha256.clone(),
            bytes: read.snapshot.bytes,
            requires: chosen.requires.clone(),
            crates: old.crates_of(id, &read.snapshot.sha256),
        });
        snapshots.insert(id.clone(), read.snapshot.clone());
        plugins.extend(read.plugins.iter().cloned());
    }
    packages.extend(locals.iter().map(|(local, path)| local_lock(local, path)));
    let lock = Lock::new(packages);
    let total = lock
        .packages
        .iter()
        .fold(0u64, |sum, p| sum.saturating_add(p.bytes));
    if total > ctx.limits.project_bytes {
        return refused("together the packages are larger than a project may hold");
    }
    check_collisions(project, &snapshots, None)?;
    check_plugin_names(project, &plugins)?;

    let off =
        ProjectPlugins::from_project_file(Some(&before.descriptor))
            .map_err(|error| Error::Refused(error.to_string()))?;
    let turn_on: BTreeSet<String> = snapshots
        .values()
        .flat_map(|s| s.manifest.requires.iter())
        .filter(|plugin| off.listed.get(*plugin) == Some(&false))
        .cloned()
        .collect();
    let download_bytes = lock
        .packages
        .iter()
        .filter(|p| old.get(&p.id).is_none_or(|o| o.commit != p.commit))
        .fold(0u64, |sum, p| sum.saturating_add(p.bytes));
    Ok(Preview {
        changes: changes(&old, &lock),
        lock,
        plugins,
        turn_on: turn_on.into_iter().collect(),
        download_bytes,
        notes,
    })
}
