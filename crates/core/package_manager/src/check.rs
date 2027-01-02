//! For a package's author: make a new package folder, and check one before a
//! tag is pushed. Neither uses the network.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use engine_fs::virtual_fs;
use git2::{ObjectType, Repository, TreeWalkMode, TreeWalkResult};

use crate::content::CLASS_FILE;
use crate::fetch::{releases, releases_of};
use crate::id::check_package_id;
use crate::manifest::{Manifest, MANIFEST_FILE};
use crate::project::disk_error;
use crate::snapshot::{asset_table, class_id, inspect, join, Origin};
use crate::{refused, Context, Error, Result};

/// What [`check_package`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub id: String,
    pub version: String,
    pub files: usize,
    pub bytes: u64,
    /// Each stops the package from being published as it is.
    pub problems: Vec<String>,
    /// Worth a look.
    pub warnings: Vec<String>,
}

/// A new content package in `folder`, which must not exist or be empty. It has
/// no asset yet, and passes [`check_package`] as it is.
pub fn new_package(folder: &Path, id: &str) -> Result<()> {
    check_package_id(id)?;
    if virtual_fs::is_symlink(folder).unwrap_or(false) {
        return refused(format!("{} is a link", folder.display()));
    }
    if virtual_fs::exists(folder).map_err(|e| disk_error(folder, e))?
        && !virtual_fs::list_dir(folder)
            .map_err(|e| disk_error(folder, e))?
            .is_empty()
    {
        return refused(format!("{} is not empty", folder.display()));
    }
    let content = folder.join("content");
    virtual_fs::create_dir_all(&content).map_err(|e| disk_error(&content, e))?;
    let manifest = format!(
        "id = \"{id}\"\nname = \"{id}\"\nversion = \"0.1.0\"\ndescription = \"\"\nlicense = \"\"\n# The oldest engine it works with.\n# engine = \"{}\"\ncontent = \"content\"\n",
        crate::engine_version()
    );
    // The id table, empty. A package has at least one file in its content
    // folder, and git keeps no folder without one.
    let ids = engine_fs::file_index::asset_id_manifest([]);
    let readme = format!(
        "# {id}\n\nFiles in `content/` are shown to projects as `plugins/{id}/`.\nRefer to them by that path. Publish a version by pushing the tag `v0.1.0`.\n"
    );
    for (path, data) in [
        (folder.join(MANIFEST_FILE), manifest.into_bytes()),
        (folder.join("README.md"), readme.into_bytes()),
        (content.join("asset_ids.json"), ids),
    ] {
        virtual_fs::create_file(&path, &data).map_err(|e| disk_error(&path, e))?;
    }
    Ok(())
}

/// What a commit of a package folder leaves out: what git ignores and does not
/// track, such as the `target/` of a plugin its author built. A person who adds
/// the package never gets these files.
struct LeftOut {
    repository: Repository,
    /// The folder in the work tree: empty, or ending in `/`.
    root: String,
    /// Everything git tracks, relative to the work tree.
    tracked: BTreeSet<String>,
}

impl LeftOut {
    /// `None` when git does not say what of `folder` it leaves out: the folder
    /// is in no work tree, or is ignored there as a whole.
    fn of(folder: &Path) -> Option<Self> {
        let repository = Repository::discover(folder).ok()?;
        let workdir = virtual_fs::canonicalize(repository.workdir()?).ok()?;
        let folder = virtual_fs::canonicalize(folder).ok()?;
        let mut root = String::new();
        for part in folder.strip_prefix(&workdir).ok()?.components() {
            root.push_str(part.as_os_str().to_str()?);
            root.push('/');
        }
        if !root.is_empty()
            && repository
                .is_path_ignored(root.trim_end_matches('/'))
                .ok()?
        {
            return None;
        }
        let tracked = repository
            .index()
            .ok()?
            .iter()
            .filter_map(|entry| String::from_utf8(entry.path).ok())
            .collect();
        Some(Self {
            repository,
            root,
            tracked,
        })
    }

    /// Whether the file or folder at `relative` in the package is left out.
    fn has(&self, relative: &str, is_dir: bool) -> bool {
        let path = format!("{}{relative}", self.root);
        let tracked = if is_dir {
            let inside = format!("{path}/");
            self.tracked
                .range(inside.clone()..)
                .next()
                .is_some_and(|first| first.starts_with(&inside))
        } else {
            self.tracked.contains(&path)
        };
        !tracked && self.repository.is_path_ignored(&path).unwrap_or(false)
    }
}

/// Every file below `folder` that a commit of it would hold, `/` separated,
/// without git's own folder.
fn files_of(ctx: &Context<'_>, folder: &Path) -> Result<Vec<String>> {
    let left_out = LeftOut::of(folder);
    let mut found = Vec::new();
    let mut folders = vec![String::new()];
    while let Some(prefix) = folders.pop() {
        ctx.checkpoint()?;
        let dir = join(folder, &prefix);
        // The disk as it is, content of a mounted package included.
        let entries = virtual_fs::base_provider()
            .list_dir(&dir)
            .map_err(|e| disk_error(&dir, e))?;
        for entry in entries {
            if entry.name == ".git" {
                continue;
            }
            let path = dir.join(&entry.name);
            if virtual_fs::is_symlink(&path).map_err(|e| disk_error(&path, e))? {
                return refused(format!("{} is a link", path.display()));
            }
            let relative = format!("{prefix}{}", entry.name);
            if left_out
                .as_ref()
                .is_some_and(|left_out| left_out.has(&relative, entry.is_dir))
            {
                continue;
            }
            if entry.is_dir {
                folders.push(format!("{relative}/"));
            } else {
                // Refused here as adding it would be, before it is read.
                let size = virtual_fs::base_provider()
                    .metadata(&path)
                    .map_err(|e| disk_error(&path, e))?
                    .size;
                if size > ctx.limits.file_bytes {
                    return refused(format!("`{relative}` is too large for a package"));
                }
                found.push(relative);
            }
            if found.len() > ctx.limits.files {
                return refused("the package has too many files");
            }
        }
    }
    Ok(found)
}

/// Check the package in `folder` as adding it would, and for what only its
/// author can put right.
pub fn check_package(ctx: &Context<'_>, folder: &Path) -> Result<CheckReport> {
    let files = files_of(ctx, folder)?;
    let count = files.len();
    let snapshot = inspect(ctx, Origin::Store, files.clone(), &mut |name| {
        let path = join(folder, name);
        virtual_fs::read_file(&path).map_err(|e| disk_error(&path, e))
    })?;
    let manifest = &snapshot.manifest;
    let mut report = CheckReport {
        id: manifest.id.clone(),
        version: manifest.version.to_string(),
        files: count,
        bytes: snapshot.bytes,
        ..CheckReport::default()
    };
    if manifest.license.is_empty() {
        report
            .warnings
            .push("no `license`: others cannot tell what they may do with it".to_owned());
    }
    if let Some(engine) = manifest.engine.as_ref().filter(|e| **e > ctx.engine) {
        report
            .warnings
            .push(format!("`engine` is {engine}, and this is {}", ctx.engine));
    }
    for sample in &manifest.samples {
        if !virtual_fs::is_dir(&join(folder, &sample.path)) {
            report
                .problems
                .push(format!("the sample folder `{}` is not there", sample.path));
        }
    }

    let content = join(folder, &manifest.content);
    let allowed: BTreeSet<&str> = manifest
        .dependencies
        .iter()
        .map(|d| d.id.as_str())
        .chain(manifest.requires.iter().map(String::as_str))
        .chain([manifest.id.as_str()])
        .collect();
    let content_prefix = format!("{}/", manifest.content);
    for file in &files {
        ctx.checkpoint()?;
        let Ok(data) = virtual_fs::read_file(&join(folder, file)) else {
            continue;
        };
        for other in referenced_folders(&data) {
            if !allowed.contains(other.as_str()) {
                report.warnings.push(format!(
                    "`{file}` refers to `plugins/{other}/`, which is not this package, a dependency or in `requires`"
                ));
            }
        }
    }
    // The ids of assets name files that are there.
    let table = content.join("asset_ids.json");
    if !manifest.content.is_empty() && virtual_fs::is_file(&table) {
        let data = virtual_fs::read_file(&table).map_err(|e| disk_error(&table, e))?;
        for (_, path) in asset_table(&data, "asset_ids.json")? {
            if !files.contains(&format!("{content_prefix}{path}")) {
                report
                    .problems
                    .push(format!("asset_ids.json names `{path}`, which is not there"));
            }
        }
    }
    check_published_ids(folder, manifest, &files, &mut report)?;
    report.problems.dedup();
    report.warnings.dedup();
    Ok(report)
}

/// The names after `plugins/` in `data`.
fn referenced_folders(data: &[u8]) -> BTreeSet<String> {
    const FOLDER: &[u8] = b"plugins/";
    data.windows(FOLDER.len())
        .enumerate()
        .filter(|(_, window)| *window == FOLDER)
        .filter_map(|(at, _)| {
            let rest = &data[at + FOLDER.len()..];
            let end = rest
                .iter()
                .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))?;
            // Only a path into the folder is a reference.
            (end > 0 && rest[end] == b'/')
                .then(|| String::from_utf8_lossy(&rest[..end]).into_owned())
        })
        .collect()
}

/// Ids by the content file that has them: a class's folder, an asset's path.
type Ids = BTreeMap<String, BTreeSet<String>>;

fn add_ids(ids: &mut Ids, name: &str, data: &[u8]) -> Result<()> {
    if name.eq_ignore_ascii_case("asset_ids.json") {
        for (id, path) in asset_table(data, name)? {
            ids.entry(path).or_default().insert(id);
        }
    } else if name
        .rsplit('/')
        .next()
        .is_some_and(|last| last.eq_ignore_ascii_case(CLASS_FILE))
    {
        if let Some(id) = class_id(data) {
            ids.entry(name.to_owned()).or_default().insert(id);
        }
    }
    Ok(())
}

/// No id published under the newest version tag has changed or gone: levels of
/// other projects refer to them.
fn check_published_ids(
    folder: &Path,
    manifest: &Manifest,
    files: &[String],
    report: &mut CheckReport,
) -> Result<()> {
    let git = |e: git2::Error| Error::Disk(e.message().to_owned());
    let unchecked = |report: &mut CheckReport, why: &str| {
        report
            .warnings
            .push(format!("published ids were not compared: {why}"));
    };
    let Ok(repository) = Repository::discover(folder) else {
        unchecked(report, "the folder is not in a git repository");
        return Ok(());
    };
    let mut tags = Vec::new();
    for reference in repository.references_glob("refs/tags/*").map_err(git)? {
        let reference = reference.map_err(git)?;
        let Ok(name) = reference.name() else { continue };
        let Some(tag) = name.strip_prefix("refs/tags/") else {
            continue;
        };
        if let Ok(commit) = reference.peel_to_commit() {
            tags.push((tag.to_owned(), commit.id()));
        }
    }
    let tags = releases(tags);
    let Some(last) = releases_of(&tags, Some(&manifest.id)).into_iter().next() else {
        unchecked(report, "no version is tagged yet");
        return Ok(());
    };
    let root = repository.workdir().and_then(|workdir| {
        let workdir = virtual_fs::canonicalize(workdir).ok()?;
        let folder = virtual_fs::canonicalize(folder).ok()?;
        folder.strip_prefix(&workdir).ok().map(Path::to_path_buf)
    });
    let Some(root) = root else {
        unchecked(report, "the folder is outside the repository's work tree");
        return Ok(());
    };
    let mut tree = repository
        .find_commit(last.commit)
        .and_then(|c| c.tree())
        .map_err(git)?;
    // The content folder is the one that version named: it may have been
    // renamed since.
    let published_manifest = tree
        .get_path(&root.join(MANIFEST_FILE))
        .ok()
        .and_then(|entry| repository.find_blob(entry.id()).ok())
        .and_then(|blob| {
            Manifest::parse_downloaded(std::str::from_utf8(blob.content()).ok()?).ok()
        });
    let Some(published_manifest) = published_manifest else {
        unchecked(report, "the manifest of the last version cannot be read");
        return Ok(());
    };
    // A version of plugins alone published no id.
    if published_manifest.content.is_empty() {
        return Ok(());
    }
    match tree.get_path(&root.join(&published_manifest.content)) {
        Ok(entry) => tree = repository.find_tree(entry.id()).map_err(git)?,
        Err(_) => {
            unchecked(report, "the last version has no content folder");
            return Ok(());
        }
    }
    let mut blobs = Vec::new();
    tree.walk(TreeWalkMode::PreOrder, |prefix, entry| {
        if entry.kind() == Some(ObjectType::Blob) {
            if let Ok(name) = std::str::from_utf8(entry.name_bytes()) {
                blobs.push((format!("{prefix}{name}"), entry.id()));
            }
        }
        TreeWalkResult::Ok
    })
    .map_err(git)?;
    let mut published = Ids::new();
    for (name, id) in blobs {
        let relevant = name.eq_ignore_ascii_case("asset_ids.json")
            || name.to_ascii_lowercase().ends_with(CLASS_FILE);
        if relevant {
            let blob = repository.find_blob(id).map_err(git)?;
            add_ids(&mut published, &name, blob.content())?;
        }
    }
    let content = join(folder, &manifest.content);
    let mut current = Ids::new();
    // Every class there is now, not only where the published ones were: a
    // class folder that was renamed keeps its id.
    let prefix = format!("{}/", manifest.content);
    let classes = files
        .iter()
        .filter_map(|file| file.strip_prefix(&prefix))
        .filter(|name| {
            let last = name.rsplit('/').next();
            last.is_some_and(|last| last.eq_ignore_ascii_case(CLASS_FILE))
        });
    let table = (!manifest.content.is_empty()).then_some("asset_ids.json");
    for name in classes.chain(table) {
        if let Ok(data) = virtual_fs::read_file(&join(&content, name)) {
            add_ids(&mut current, name, &data)?;
        }
    }
    let here: BTreeSet<&String> = current.values().flatten().collect();
    for (file, ids) in &published {
        for id in ids.iter().filter(|id| !here.contains(id)) {
            report.problems.push(format!(
                "the id {id} of `{file}`, published in {}, has changed or gone",
                last.version
            ));
        }
    }
    Ok(())
}
