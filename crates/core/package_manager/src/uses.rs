//! What in a project uses a package, for the review of a removal.
//!
//! A reference to a package is its path, `plugins/<id>/...`, or the id of one
//! of its assets or classes. Both are looked for in the bytes of every file of
//! the project. The answer can be incomplete (a path built by a script, a
//! compressed asset, a file past the limits), and says when it knows it is.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use engine_fs::virtual_fs;
use engine_fs::UNINDEXED_DIRS;

use crate::content::CLASS_FILE;
use crate::lock::LockedPackage;
use crate::manifest::{Manifest, MANIFEST_FILE};
use crate::snapshot::{asset_table, class_id, join};
use crate::store;
use crate::{Context, Result};

/// The most files named for one removal.
const MOST_FOUND: usize = 100;
/// A file past this is not read.
const MOST_FILE: u64 = 64 * 1024 * 1024;
/// Nothing is read past this many bytes in all.
const MOST_READ: u64 = 2 * 1024 * 1024 * 1024;
/// A shorter id would be found by chance.
const SHORTEST_ID: usize = 16;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Uses {
    /// `<package id>: <project file>`, sorted.
    pub(crate) files: Vec<String>,
    /// Something was not looked at.
    pub(crate) incomplete: bool,
}

/// The ids of the assets and classes a locked package brings, as far as its
/// folder in the store tells.
fn ids_of(ctx: &Context<'_>, project: &Path, package: &LockedPackage) -> Option<Vec<String>> {
    let folder = package.dir(project);
    let manifest = virtual_fs::read_to_string(&folder.join(MANIFEST_FILE)).ok()?;
    let manifest = Manifest::parse_downloaded(&manifest).ok()?;
    // A package of plugins alone has no asset or class ids.
    if manifest.content.is_empty() {
        return Some(Vec::new());
    }
    let content = join(&folder, &manifest.content);
    let mut ids = Vec::new();
    for (name, _, _) in store::files(&content, ctx.limits.files).ok()? {
        let last = name.rsplit('/').next().unwrap_or(&name);
        let table = name.eq_ignore_ascii_case("asset_ids.json");
        if !table && !last.eq_ignore_ascii_case(CLASS_FILE) {
            continue;
        }
        let data = virtual_fs::read_file(&join(&content, &name)).ok()?;
        if table {
            ids.extend(
                asset_table(&data, &name)
                    .ok()?
                    .into_iter()
                    .map(|(id, _)| id),
            );
        } else {
            ids.extend(class_id(&data));
        }
    }
    Some(ids)
}

/// Which of `wanted` (a path prefix or an id, each with its package) the bytes
/// of a file hold.
fn matches<'a>(
    data: &[u8],
    paths: &'a [(String, String)],
    ids: &'a BTreeMap<String, String>,
) -> BTreeSet<&'a str> {
    let mut found = BTreeSet::new();
    const FOLDER: &[u8] = b"plugins";
    for (at, window) in data.windows(FOLDER.len()).enumerate() {
        if window != FOLDER {
            continue;
        }
        let mut rest = &data[at + FOLDER.len()..];
        // `/`, or a `\` as a file may write it, once or escaped.
        let slashes = rest
            .iter()
            .take_while(|b| matches!(b, b'/' | b'\\'))
            .count();
        if slashes == 0 {
            continue;
        }
        rest = &rest[slashes..];
        for (id, package) in paths {
            // Not `acme.rocks` in `acme.rocks2`.
            let ends = rest
                .get(id.len())
                .is_none_or(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')));
            if rest.starts_with(id.as_bytes()) && ends {
                found.insert(package.as_str());
            }
        }
    }
    if !ids.is_empty() {
        for token in data.split(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))) {
            if token.len() < SHORTEST_ID {
                continue;
            }
            let package = std::str::from_utf8(token).ok().and_then(|t| ids.get(t));
            found.extend(package.map(String::as_str));
        }
    }
    found
}

/// The files of the project that use one of `packages`.
pub(crate) fn find(ctx: &Context<'_>, project: &Path, packages: &[&LockedPackage]) -> Result<Uses> {
    let mut uses = Uses::default();
    if packages.is_empty() {
        return Ok(uses);
    }
    let mut paths = Vec::new();
    let mut ids = BTreeMap::new();
    for package in packages {
        paths.push((package.id.clone(), package.id.clone()));
        match ids_of(ctx, project, package) {
            Some(found) => ids.extend(
                found
                    .into_iter()
                    .filter(|id| id.len() >= SHORTEST_ID)
                    .map(|id| (id, package.id.clone())),
            ),
            // Not downloaded: only paths can be looked for.
            None => uses.incomplete = true,
        }
    }
    (ctx.progress)("looking for what uses the package");
    // A `path` package's own files are not a use of it.
    let own: Vec<_> = packages
        .iter()
        .filter(|p| p.path.is_some())
        .map(|p| p.dir(project))
        .collect();
    let mut read = 0u64;
    let mut folders = vec![(project.to_path_buf(), String::new(), 0usize)];
    while let Some((folder, prefix, depth)) = folders.pop() {
        // The disk as it is: what a `path` package holds uses things too.
        let Ok(entries) = virtual_fs::base_provider().list_dir(&folder) else {
            uses.incomplete = true;
            continue;
        };
        for entry in entries {
            ctx.checkpoint()?;
            let path = folder.join(&entry.name);
            if virtual_fs::is_symlink(&path).unwrap_or(true) {
                continue;
            }
            let relative = format!("{prefix}{}", entry.name);
            if entry.is_dir {
                let skip = UNINDEXED_DIRS.contains(&entry.name.as_str())
                    || entry.name == ".pulsar"
                    || (depth == 0 && entry.name == "plugins")
                    || own.contains(&path);
                if depth >= 32 {
                    uses.incomplete = true;
                } else if !skip {
                    folders.push((path, format!("{relative}/"), depth + 1));
                }
                continue;
            }
            if entry.size > MOST_FILE || read.saturating_add(entry.size) > MOST_READ {
                uses.incomplete = true;
                continue;
            }
            let Ok(data) = virtual_fs::read_file(&path) else {
                uses.incomplete = true;
                continue;
            };
            read += data.len() as u64;
            for package in matches(&data, &paths, &ids) {
                if uses.files.len() >= MOST_FOUND {
                    uses.incomplete = true;
                } else {
                    uses.files.push(format!("{package}: {relative}"));
                }
            }
        }
    }
    uses.files.sort();
    Ok(uses)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_or_an_id_is_found_and_a_longer_name_is_not() {
        let paths = vec![("acme.rocks".to_owned(), "acme.rocks".to_owned())];
        let id = "0123456789abcdef0123456789abcdef".to_owned();
        let ids = BTreeMap::from([(id.clone(), "acme.rocks".to_owned())]);
        let found = |text: &str| !matches(text.as_bytes(), &paths, &ids).is_empty();
        assert!(found("\"plugins/acme.rocks/a.mesh\""));
        assert!(found("plugins\\\\acme.rocks\\\\a.mesh"));
        assert!(found(&format!("{{\"asset\":\"{id}\"}}")));
        assert!(!found("plugins/acme.rocks2/a.mesh"));
        assert!(!found("acme.rocks plugins"));
    }
}
