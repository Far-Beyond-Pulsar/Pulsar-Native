//! `path` packages: a folder of the project that is a package being written.
//! Its content is shown at `plugins/<id>/` like any other's, and can be
//! changed there.

use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;

use crate::check::new_package;
use crate::id::GitHubRepo;
use crate::id::{check_local_path, check_package_id};
use crate::lock::{Lock, LockedPackage};
use crate::manifest::{version, Manifest, MANIFEST_FILE};
use crate::plan::{agreement, check_project, Plan};
use crate::project::{self, disk_error, read_optional, Asked, Entry, Files, Published};
use crate::resolve::Source;
use crate::snapshot::{inspect_folder, join};
use crate::store;
use crate::trust;
use crate::{apply, refused, Context, Error, Result};

/// Where a new or copied package goes.
pub fn local_folder(id: &str) -> String {
    format!("packages/{id}")
}

/// A link anywhere on the way would show, and let the editor write, another
/// folder than the one `Pulsar.toml` names.
pub(crate) fn check_no_links(project: &Path, relative: &str) -> Result<()> {
    let mut path = project.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
        if virtual_fs::is_symlink(&path).unwrap_or(false) {
            return refused(format!("{} is a link", path.display()));
        }
    }
    Ok(())
}

/// The package in `<project>/<path>` and the directory of its content, which
/// is inside the project and reached through no link.
pub(crate) fn read(project: &Path, id: &str, path: &str) -> Result<(Manifest, PathBuf)> {
    check_local_path(path)?;
    check_no_links(project, path)?;
    let file = join(project, path).join(MANIFEST_FILE);
    let Some(text) = read_optional(&file)? else {
        return refused(format!("`{path}` has no {MANIFEST_FILE}"));
    };
    let manifest = Manifest::parse(&text)?;
    if manifest.id != id {
        return refused(format!("`{path}` holds `{}`, not `{id}`", manifest.id));
    }
    let inside = format!("{path}/{}", manifest.content);
    check_no_links(project, &inside)?;
    let content = join(project, &inside);
    Ok((manifest, content))
}

/// The files as they are, agreeing, to change one entry of.
fn agreed(project: &Path) -> Result<(Files, Lock)> {
    check_project(project)?;
    let before = Files::read(project)?;
    let lock = match &before.lock {
        Some(text) => Lock::parse(text)?,
        None => Lock::new(Vec::new()),
    };
    agreement(
        &before.entries()?,
        &project::local_entries(&before.descriptor)?,
        &lock,
    )
    .map_err(Error::Disagree)?;
    Ok((before, lock))
}

/// Write both files: `packages` is the whole new lock.
fn commit(
    ctx: &Context<'_>,
    project: &Path,
    before: Files,
    descriptor: String,
    packages: Vec<LockedPackage>,
) -> Result<()> {
    apply(
        ctx,
        &Plan::of_files(project, before, descriptor, Lock::new(packages)),
    )
}

/// The folder for a new `path` package, which must not exist.
fn free_folder(project: &Path, id: &str) -> Result<(String, PathBuf)> {
    let path = local_folder(id);
    check_no_links(project, &path)?;
    let folder = join(project, &path);
    if virtual_fs::exists(&folder).map_err(|e| disk_error(&folder, e))? {
        return refused(format!("`{path}` is there already"));
    }
    Ok((path, folder))
}

/// Make `packages/<id>/` as [`new_package`] does, and list it.
pub fn new_in_project(ctx: &Context<'_>, project: &Path, id: &str) -> Result<()> {
    check_package_id(id)?;
    let (before, lock) = agreed(project)?;
    if lock.get(id).is_some() {
        return refused(format!("the project already has `{id}`"));
    }
    if virtual_fs::folder_segments()
        .iter()
        .any(|(plugin, name)| plugin.eq_ignore_ascii_case(id) || name.eq_ignore_ascii_case(id))
    {
        return refused(format!("`{id}` is the folder of an installed plugin"));
    }
    let (path, folder) = free_folder(project, id)?;
    let result = (|| -> Result<()> {
        new_package(&folder, id)?;
        let (manifest, _) = read(project, id, &path)?;
        let descriptor = project::set_local(&before.descriptor, id, &path, None)?;
        let mut packages = lock.packages.clone();
        packages.push(LockedPackage::local(
            id.to_owned(),
            manifest.version.to_string(),
            path.clone(),
            Vec::new(),
        ));
        commit(ctx, project, before, descriptor, packages)
    })();
    if result.is_err() && virtual_fs::is_dir(&folder) {
        let _ = virtual_fs::delete_path(&folder);
    }
    result
}

/// Copy the downloaded package `id` to `packages/<id>/` and use it from there.
/// Its path under `plugins/` and its ids stay; the download is not changed.
pub fn edit_in_project(ctx: &Context<'_>, project: &Path, id: &str) -> Result<()> {
    let (before, lock) = agreed(project)?;
    let Some(locked) = lock.get(id) else {
        return refused(format!("the project has no package `{id}`"));
    };
    if locked.path.is_some() {
        return refused(format!("`{id}` is in the project already"));
    }
    let source = locked.dir(project);
    if !trust::is_trusted(ctx.remotes.cache(), &source, locked) {
        return refused(format!("`{id}` is not downloaded: restore it first"));
    }
    let snapshot = inspect_folder(ctx, &source)?;
    if snapshot.sha256 != locked.sha256 {
        return refused(format!("the files of `{id}` changed: restore it first"));
    }
    if !snapshot.plugins.is_empty() {
        return refused(format!(
            "`{id}` has plugins, and a package with plugins cannot be edited in the project yet"
        ));
    }
    // Kept with the entry, to go back to.
    let listed = before.entries()?.remove(id);
    let asked = match listed.as_ref().map(|entry| &entry.asked) {
        Some(Asked::Rev(_)) => Asked::Rev(locked.commit.clone()),
        _ => Asked::Version(version(&locked.version, "Pulsar.lock")?),
    };
    let source_of_entry = match &listed {
        Some(entry) => entry.source.clone(),
        None => Source {
            repo: GitHubRepo::parse(&locked.github)?,
            folder: locked.folder.clone(),
        },
    };
    let published = Published {
        entry: Entry {
            source: source_of_entry,
            asked,
        },
        commit: locked.commit.clone(),
        listed: listed.is_some(),
    };
    let (path, folder) = free_folder(project, id)?;
    let staging = join(project, "packages").join(format!(".copy-{}", std::process::id()));
    if virtual_fs::is_symlink(&staging).is_ok() {
        return refused(format!("{} is in the way", staging.display()));
    }
    let result = (|| -> Result<()> {
        for (name, _, _) in store::files(&source, ctx.limits.files)? {
            ctx.checkpoint()?;
            (ctx.progress)(&format!("copying {name}"));
            let from = join(&source, &name);
            let to = join(&staging, &name);
            if let Some(dir) = to.parent() {
                virtual_fs::create_dir_all(dir).map_err(|e| disk_error(dir, e))?;
            }
            let data = virtual_fs::read_file(&from).map_err(|e| disk_error(&from, e))?;
            virtual_fs::create_file(&to, &data).map_err(|e| disk_error(&to, e))?;
        }
        virtual_fs::rename(&staging, &folder).map_err(|e| disk_error(&folder, e))?;
        let descriptor = project::set_local(&before.descriptor, id, &path, Some(&published))?;
        let mut packages: Vec<LockedPackage> = lock
            .packages
            .iter()
            .filter(|p| p.id != id)
            .cloned()
            .collect();
        packages.push(LockedPackage::local(
            id.to_owned(),
            locked.version.clone(),
            path.clone(),
            locked.requires.clone(),
        ));
        commit(ctx, project, before, descriptor, packages)
    })();
    if result.is_err() {
        for left in [&staging, &folder] {
            if virtual_fs::is_dir(left) {
                let _ = virtual_fs::delete_path(left);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_link_anywhere_on_the_way_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let outside = temp.path().join("outside");
        engine_fs::virtual_fs::create_dir_all(&project.join("packages/real/content")).unwrap();
        engine_fs::virtual_fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, project.join("packages/link")).unwrap();

        assert!(check_no_links(&project, "packages/real/content").is_ok());
        assert!(check_no_links(&project, "packages/not-there").is_ok());
        for through in ["packages/link", "packages/link/content"] {
            let why = check_no_links(&project, through).unwrap_err();
            assert!(why.to_string().contains("is a link"), "{why}");
        }
    }
}
