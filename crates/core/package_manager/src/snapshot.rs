//! A package at one commit: every file of it checked and hashed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_fs::sync::rules::check_path;
use engine_fs::virtual_fs;
use pulsar_language::LanguageRegistry;
use sha2::{Digest, Sha256};

use crate::code::{self, PluginListing};
use crate::content::{self, CLASS_FILE};
use crate::git;
use crate::manifest::{Declared, Manifest, MANIFEST_FILE};
use crate::project::disk_error;
use crate::store;
use crate::{refused, Context, Error, Result};

#[derive(Debug)]
pub(crate) enum Origin {
    Git {
        repository: PathBuf,
        blobs: Vec<git::Blob>,
    },
    /// Already in the store.
    Store,
}

#[derive(Debug)]
pub(crate) struct Class {
    pub(crate) name: String,
    pub(crate) id: String,
    pub(crate) file: String,
}

/// A package at one commit, checked.
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) manifest: Manifest,
    pub(crate) origin: Origin,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    /// Of its content: asset id and file.
    pub(crate) asset_ids: Vec<(String, String)>,
    pub(crate) classes: Vec<Class>,
    /// Empty for a content package.
    pub(crate) plugins: Vec<PluginListing>,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Check every file of a package and hash them. `files` are its paths.
pub(crate) fn inspect(
    ctx: &Context<'_>,
    origin: Origin,
    mut files: Vec<String>,
    read: &mut dyn FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Snapshot> {
    files.sort();
    content::check_paths(files.iter().map(String::as_str))?;
    if !files.iter().any(|f| f == MANIFEST_FILE) {
        return refused(format!(
            "there is no {MANIFEST_FILE}: this is not a package"
        ));
    }
    let manifest = String::from_utf8(read(MANIFEST_FILE)?)
        .map_err(|_| Error::Refused(format!("{MANIFEST_FILE} is not text")))?;
    let declared = Declared::parse(&manifest)?;
    let code = {
        let names: BTreeSet<&str> = files.iter().map(String::as_str).collect();
        code::read(&declared, &names, read)?
    };
    let manifest = declared.manifest;
    let in_code = |path: &str| {
        code.roots.iter().any(|root| {
            path.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    let languages = LanguageRegistry::current();
    let large: BTreeSet<&str> = match &origin {
        Origin::Git { blobs, .. } => blobs
            .iter()
            .filter(|b| b.lfs.is_some())
            .map(|b| b.path.as_str())
            .collect(),
        Origin::Store => BTreeSet::new(),
    };
    for file in &files {
        if !code.plugins.is_empty() && file.split('/').any(|p| p.eq_ignore_ascii_case(".cargo")) {
            return refused(format!("`{file}` changes how Cargo runs"));
        }
        if in_code(file) {
            content::check_code_name(file)?;
            // Source is what a person can read in the repository.
            if large.contains(file.as_str()) {
                return refused(format!(
                    "`{file}` is a Git LFS file, and source to build is not"
                ));
            }
        } else {
            content::check_name(file, &languages)?;
        }
    }
    content::check_class_folders(files.iter().map(String::as_str).filter(|f| !in_code(f)))?;
    // A package of plugins alone has no content folder.
    let content_prefix = (!manifest.content.is_empty()).then(|| format!("{}/", manifest.content));
    if let Some(prefix) = &content_prefix {
        if !files.iter().any(|f| f.starts_with(prefix.as_str())) {
            return refused(format!(
                "`{}` has no file in its content folder `{}`",
                manifest.id, manifest.content
            ));
        }
    }

    let mut hasher = Sha256::new();
    let mut bytes = 0u64;
    let mut classes = Vec::new();
    let mut asset_ids = Vec::new();
    for file in &files {
        ctx.checkpoint()?;
        let data = read(file)?;
        if in_code(file) {
            content::check_code_start(file, &data)?;
        } else {
            content::check_start(file, &data)?;
        }
        bytes = bytes.saturating_add(data.len() as u64);
        if bytes > ctx.limits.package_bytes {
            return refused("the package is larger than a package may be");
        }
        hasher.update(file.as_bytes());
        hasher.update([0]);
        hasher.update((data.len() as u64).to_le_bytes());
        hasher.update(Sha256::digest(&data));
        let Some(inside) = content_prefix
            .as_deref()
            .and_then(|prefix| file.strip_prefix(prefix))
        else {
            continue;
        };
        let (folder, name) = inside.rsplit_once('/').unwrap_or(("", inside));
        if name.eq_ignore_ascii_case(CLASS_FILE) {
            let Some(id) = class_id(&data) else {
                return refused(format!("`{file}` has no `class_id`"));
            };
            classes.push(Class {
                name: class_name(folder.rsplit('/').next().unwrap_or(folder)),
                id,
                file: file.clone(),
            });
        }
        // Windows and macOS open this file however its name is cased.
        if inside.eq_ignore_ascii_case("asset_ids.json") {
            asset_ids = asset_table(&data, file)?;
        }
    }
    drop(large);
    Ok(Snapshot {
        manifest,
        origin,
        bytes,
        sha256: hex(hasher.finalize().as_slice()),
        asset_ids,
        classes,
        plugins: code.plugins,
    })
}

pub(crate) fn class_name(folder: &str) -> String {
    let lower = folder.to_ascii_lowercase();
    lower.strip_suffix(".class").unwrap_or(&lower).to_owned()
}

pub(crate) fn class_id(data: &[u8]) -> Option<String> {
    let meta: serde_json::Value = serde_json::from_slice(data).ok()?;
    let id = meta.get("class_id")?.as_str()?.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// `(id, path)` of an `asset_ids.json`.
pub(crate) fn asset_table(data: &[u8], file: &str) -> Result<Vec<(String, String)>> {
    #[derive(serde::Deserialize)]
    struct Table {
        #[serde(default)]
        assets: BTreeMap<String, BTreeMap<String, String>>,
    }
    let table: Table = serde_json::from_slice(data)
        .or_else(|error| refused(format!("`{file}` cannot be read: {error}")))?;
    let mut ids = Vec::new();
    for (path, kinds) in table.assets {
        if check_path(&path).is_err() {
            return refused(format!("`{file}` names `{path}`, which leaves the package"));
        }
        ids.extend(kinds.into_values().map(|id| (id, path.clone())));
    }
    Ok(ids)
}

/// The package in a folder of the store.
pub(crate) fn inspect_folder(ctx: &Context<'_>, dir: &Path) -> Result<Snapshot> {
    let files = store::files(dir, ctx.limits.files)?;
    if files.len() > ctx.limits.files || files.iter().any(|(_, s, _)| *s > ctx.limits.file_bytes) {
        return refused(format!("{} is larger than a package may be", dir.display()));
    }
    let names = files.into_iter().map(|(name, _, _)| name).collect();
    inspect(ctx, Origin::Store, names, &mut |name| {
        let path = join(dir, name);
        virtual_fs::read_file(&path).map_err(|e| disk_error(&path, e))
    })
}

pub(crate) fn join(root: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |path, part| path.join(part))
}
