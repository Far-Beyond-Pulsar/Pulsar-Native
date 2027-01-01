//! Writing a plan into the project, all of it or nothing.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_fs::disk_budget::{self, Root};
use engine_fs::sync::rules::check_path;
use engine_fs::virtual_fs;
use git2::Repository;

use crate::git;
use crate::local;
use crate::lock::{Lock, LockedPackage};
use crate::plan::{
    check_project, plan_add, plan_add_with_code, plan_remove, plan_restore, plan_update,
};
use crate::plan::{AddRequest, Plan};
use crate::project::{self, disk_error, read_optional, write_or_remove, Files};
use crate::snapshot::{inspect_folder, join, Origin};
use crate::store;
use crate::trust;
use crate::{refused, Context, Error, Result};

const IGNORE_LINE: &str = "/.pulsar/packages/";

/// Write what `plan` showed. On an error or a cancel the project is left as it
/// was.
pub fn apply(ctx: &Context<'_>, plan: &Plan) -> Result<()> {
    let project = plan.project.as_path();
    check_project(project)?;
    ctx.checkpoint()?;
    if plan.lock.packages.iter().all(|p| p.path.is_some())
        && !virtual_fs::is_dir(&store::root(project))
    {
        unchanged_since(plan)?;
        return write_files(plan);
    }
    let pulsar = project.join(".pulsar");
    let had_pulsar = virtual_fs::is_dir(&pulsar);
    let had_store = virtual_fs::is_dir(&store::root(project));

    let result = install(ctx, plan);
    if result.is_err() {
        if !had_store {
            store::remove_if_unused(project);
        }
        if !had_pulsar && virtual_fs::list_dir(&pulsar).is_ok_and(|e| e.is_empty()) {
            let _ = virtual_fs::delete_path(&pulsar);
        }
    }
    trim_cache(ctx);
    result
}

fn unchanged_since(plan: &Plan) -> Result<()> {
    if Files::read(&plan.project)? != plan.before {
        return refused("Pulsar.toml or Pulsar.lock changed since this was planned: try again");
    }
    Ok(())
}

/// `Pulsar.toml` first and the lock last: stopped between the two, they
/// disagree, which `restore` puts right.
fn write_files(plan: &Plan) -> Result<()> {
    let descriptor = project::descriptor_path(&plan.project);
    let lock = project::lock_path(&plan.project);
    let lock_text = (!plan.lock.packages.is_empty())
        .then(|| plan.lock.to_text())
        .transpose()?;
    // A restore that changes no entry keeps the file's bytes.
    let same_lock = plan
        .before
        .lock
        .as_deref()
        .and_then(|text| Lock::parse(text).ok())
        .is_some_and(|old| old == plan.lock);
    let wrote_descriptor = plan.descriptor != plan.before.descriptor;
    if wrote_descriptor {
        write_or_remove(&descriptor, Some(&plan.descriptor))?;
    }
    if !same_lock {
        if let Err(error) = write_or_remove(&lock, lock_text.as_deref()) {
            if wrote_descriptor {
                write_or_remove(&descriptor, Some(&plan.before.descriptor))?;
            }
            return Err(error);
        }
    }
    Ok(())
}

/// Everything that writes is done under the store's lock, the `.gitignore`
/// line and taking it back included.
fn install(ctx: &Context<'_>, plan: &Plan) -> Result<()> {
    let _lock = store::lock(&plan.project)?;
    unchanged_since(plan)?;
    let ignore = plan.project.join(".gitignore");
    let ignored = read_optional(&ignore)?;
    let result = switch_over(ctx, plan, ignored.as_deref());
    if result.is_err() && read_optional(&ignore)? != ignored {
        write_or_remove(&ignore, ignored.as_deref())?;
    }
    result
}

fn switch_over(ctx: &Context<'_>, plan: &Plan, ignored: Option<&str>) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let project = plan.project.as_path();
    // Before the first file: a store that git or the file index sees would
    // be committed, and every asset in it indexed twice.
    let text = ignored.unwrap_or_default();
    let listed = text.lines().any(|line| {
        line.trim().trim_start_matches('/').trim_end_matches('/') == ".pulsar/packages"
    });
    if !listed && plan.lock.packages.iter().any(|p| p.path.is_none()) {
        let gap = if text.is_empty() || text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        write_or_remove(
            &project.join(".gitignore"),
            Some(&format!("{text}{gap}{IGNORE_LINE}\n")),
        )?;
    }

    let root = store::root(project);
    // A folder nothing is at, a link included: writing through one would
    // write wherever it leads.
    let staging = loop {
        let path = root.join(format!(
            "{}-{}-{}",
            store::STAGING,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if virtual_fs::is_symlink(&path).is_err() {
            break path;
        }
    };
    // (where it goes, what is there now)
    let mut moved: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    // The person's folder, and where in the trash it went. Kept apart from
    // `moved`: undoing that deletes what is in the way, and nothing of theirs
    // may be deleted.
    let mut retired: Option<(PathBuf, PathBuf)> = None;
    let result = (|| -> Result<()> {
        let mut new = Vec::new();
        for package in plan.lock.packages.iter().filter(|p| p.path.is_none()) {
            ctx.checkpoint()?;
            let name = package.folder_name();
            let place = root.join(&name);
            // `Ok` for anything at all there, `true` for a link.
            let link = virtual_fs::is_symlink(&place);
            let there = link.is_ok();
            if matches!(link, Ok(false)) && virtual_fs::is_dir(&place) {
                match inspect_folder(ctx, &place) {
                    Ok(snapshot) if snapshot.sha256 == package.sha256 => continue,
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    _ => {}
                }
            }
            let Some(Origin::Git { repository, blobs }) =
                plan.snapshots.get(&package.id).map(|s| &s.origin)
            else {
                return refused(format!(
                    "the files of `{}` changed while this ran: try again",
                    package.id
                ));
            };
            (ctx.progress)(&format!("writing {}", package.id));
            let staged = staging.join(&name);
            write_package(ctx, repository, blobs, &staged)?;
            if inspect_folder(ctx, &staged)?.sha256 != package.sha256 {
                return refused(format!("`{}` was not written as fetched", package.id));
            }
            new.push((staged, place, there, name));
        }
        // Everything is fetched, written and checked: switch over.
        ctx.checkpoint()?;
        let trash = match plan.retire.as_deref() {
            Some(path) if virtual_fs::is_dir(&join(project, path)) => {
                // Again: a link may have been put in the way since the plan.
                local::check_no_links(project, path)?;
                Some((join(project, path), trash_slot(project, path)?))
            }
            _ => None,
        };
        for (staged, place, there, name) in new {
            let aside = there.then(|| staging.join(format!("old-{name}")));
            if let Some(aside) = &aside {
                virtual_fs::rename(&place, aside).map_err(|e| disk_error(&place, e))?;
            }
            moved.push((place.clone(), aside));
            virtual_fs::rename(&staged, &place).map_err(|e| disk_error(&place, e))?;
        }
        // A `path` package this change returns to the published one: kept in
        // the project's trash, never deleted.
        if let Some((folder, slot)) = trash {
            virtual_fs::rename(&folder, &slot).map_err(|e| disk_error(&folder, e))?;
            retired = Some((folder, slot));
        }
        write_files(plan)
    })();

    if let Err(error) = result {
        return Err(undo(error, retired, moved, &staging));
    }
    let keep = plan
        .lock
        .packages
        .iter()
        .filter(|p| p.path.is_none())
        .map(LockedPackage::folder_name)
        .collect();
    store::collect(project, &keep);
    // Every folder now holds what git gave, here or before: remember that
    // outside the project.
    for package in plan.lock.packages.iter().filter(|p| p.path.is_none()) {
        let folder = root.join(package.folder_name());
        if let Err(error) = trust::record(ctx.remotes.cache(), &folder, package) {
            tracing::warn!("{} will not be shown until restored: {error}", package.id);
        }
    }
    Ok(())
}

/// Put the folders back that were moved before `error`: `retired` as (its
/// place, where it is), `moved` as (its place, where the old one is).
fn undo(
    error: Error,
    retired: Option<(PathBuf, PathBuf)>,
    moved: Vec<(PathBuf, Option<PathBuf>)>,
    staging: &Path,
) -> Error {
    let mut lost = Vec::new();
    if let Some((folder, slot)) = retired {
        lost.extend(put_back(&slot, &folder));
    }
    // The old folders are in the staging folder, which has to stay when one of
    // them could not be put back: it is the only copy.
    let mut keep_staging = false;
    for (place, aside) in moved.into_iter().rev() {
        if virtual_fs::is_dir(&place) {
            let _ = virtual_fs::delete_path(&place);
        }
        if let Some(failed) = aside.and_then(|aside| put_back(&aside, &place)) {
            keep_staging = true;
            lost.push(failed);
        }
    }
    if !keep_staging && virtual_fs::is_dir(staging) {
        let _ = virtual_fs::delete_path(staging);
    }
    if lost.is_empty() {
        return error;
    }
    Error::Disk(format!("{error}. {}", lost.join(". ")))
}

/// Move a folder back to `place`. If that fails, says where it still is.
fn put_back(aside: &Path, place: &Path) -> Option<String> {
    let error = virtual_fs::rename(aside, place).err()?;
    let failed = format!(
        "{} could not be put back, it is at {}: {error:#}",
        place.display(),
        aside.display()
    );
    tracing::error!("{failed}");
    Some(failed)
}

/// An unused place in `.pulsar/trash/packages` for the folder at `path`.
fn trash_slot(project: &Path, path: &str) -> Result<PathBuf> {
    let mut dir = project.join(".pulsar");
    for part in ["trash", "packages"] {
        dir.push(part);
        if virtual_fs::is_symlink(&dir).unwrap_or(false) {
            return refused(format!("{} is a link, not a folder", dir.display()));
        }
    }
    virtual_fs::create_dir_all(&dir).map_err(|e| disk_error(&dir, e))?;
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut number = 1u32;
    loop {
        let slot = dir.join(format!("{name}-{number}"));
        if virtual_fs::is_symlink(&slot).is_err() {
            return Ok(slot);
        }
        number += 1;
    }
}

/// Write the blobs of a package: plain files, no checkout.
fn write_package(
    ctx: &Context<'_>,
    repository: &Path,
    blobs: &[git::Blob],
    into: &Path,
) -> Result<()> {
    let repository = Repository::open_bare(repository).map_err(|e| disk_error(repository, e))?;
    for blob in blobs {
        ctx.checkpoint()?;
        // Checked when the snapshot was read; checked again where it is used.
        if check_path(&blob.path).is_err() {
            return refused(format!("`{}` leaves the package", blob.path));
        }
        let path = join(into, &blob.path);
        let content = match &blob.lfs {
            Some(pointer) => virtual_fs::read_file(&ctx.remotes.lfs_object(&pointer.oid))
                .map_err(|e| disk_error(&path, e))?,
            None => repository
                .find_blob(blob.id)
                .map_err(|e| disk_error(&path, e))?
                .content()
                .to_vec(),
        };
        if content.len() as u64 != blob.size {
            return refused(format!("`{}` changed size", blob.path));
        }
        if let Some(parent) = path.parent() {
            virtual_fs::create_dir_all(parent).map_err(|e| disk_error(parent, e))?;
        }
        virtual_fs::create_file(&path, &content).map_err(|e| disk_error(&path, e))?;
    }
    Ok(())
}

/// Keep the download cache within its declared limit.
fn trim_cache(ctx: &Context<'_>) {
    // The limit the user chose, in a program that registered the folders.
    let budget = disk_budget::budget(Root::User, "packages").unwrap_or(crate::CACHE_BUDGET);
    disk_budget::enforce(ctx.remotes.cache(), &budget);
}

/// Record in `Pulsar.lock` which crates from outside the engine the plugins of
/// `id`, whose files are `sha256`, compile: what a person was just shown and
/// allows. Every machine that has the lock then takes those versions.
pub fn record_crates(
    project: &Path,
    id: &str,
    sha256: &str,
    crates: &BTreeSet<String>,
) -> Result<()> {
    check_project(project)?;
    let _lock = store::lock(project)?;
    let mut lock = match &Files::read(project)?.lock {
        Some(text) => Lock::parse(text)?,
        None => return refused("the project has no Pulsar.lock"),
    };
    let entry = lock
        .packages
        .iter_mut()
        .find(|package| package.id == id && package.path.is_none() && package.sha256 == sha256);
    let Some(entry) = entry else {
        return refused(format!("the files of `{id}` changed: look at it again"));
    };
    if entry.crates == *crates {
        return Ok(());
    }
    entry.crates = crates.clone();
    let text = lock.to_text()?;
    // What is written is read back by the same rules everywhere else.
    Lock::parse(&text)?;
    write_or_remove(&project::lock_path(project), Some(&text))
}

// What crates below this one ask for (`package_interface`). Here, beside `add`,
// so that a program that manages packages links it.
inventory::submit!(package_interface::Provider {
    code_packages: |cache, project| {
        crate::code_packages(cache, project).map_err(|error| error.to_string())
    },
    record_crates: |project, id, sha256, crates| {
        record_crates(project, id, sha256, crates).map_err(|error| error.to_string())
    },
});

pub fn add(ctx: &Context<'_>, project: &Path, request: &AddRequest) -> Result<Plan> {
    let plan = plan_add(ctx, project, request)?;
    apply(ctx, &plan)?;
    Ok(plan)
}

/// [`add`] for a package that may have plugins. Nothing is allowed or built.
pub fn add_with_code(ctx: &Context<'_>, project: &Path, request: &AddRequest) -> Result<Plan> {
    let plan = plan_add_with_code(ctx, project, request)?;
    apply(ctx, &plan)?;
    Ok(plan)
}

pub fn remove(ctx: &Context<'_>, project: &Path, id: &str) -> Result<Plan> {
    let plan = plan_remove(ctx, project, id)?;
    apply(ctx, &plan)?;
    Ok(plan)
}

pub fn update(ctx: &Context<'_>, project: &Path, id: Option<&str>) -> Result<Plan> {
    let plan = plan_update(ctx, project, id)?;
    apply(ctx, &plan)?;
    Ok(plan)
}

pub fn restore(ctx: &Context<'_>, project: &Path, locked: bool) -> Result<Plan> {
    let plan = plan_restore(ctx, project, locked)?;
    apply(ctx, &plan)?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_cannot_be_put_back_is_kept_and_named() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("staging");
        let old = |name: &str| {
            let folder = staging.join(name);
            virtual_fs::create_dir_all(&folder).unwrap();
            virtual_fs::save_file(&folder.join("data.txt"), name.as_bytes()).unwrap();
            folder
        };
        let returned = (temp.path().join("fine"), Some(old("old-fine")));
        // Its parent folder is gone, so nothing can be moved there.
        let stuck = (temp.path().join("gone/pack"), Some(old("old-pack")));

        let error = undo(
            Error::Refused("no".into()),
            None,
            vec![returned.clone(), stuck.clone()],
            &staging,
        )
        .to_string();

        for part in ["no", "gone", "old-pack"] {
            assert!(error.contains(part), "{error}");
        }
        assert!(!error.contains("old-fine"), "{error}");
        assert!(virtual_fs::is_file(&returned.0.join("data.txt")));
        assert!(virtual_fs::is_file(&stuck.1.unwrap().join("data.txt")));
    }

    #[test]
    fn an_undo_that_works_keeps_the_error_and_leaves_no_staging() {
        let temp = tempfile::tempdir().unwrap();
        let staging = temp.path().join("staging");
        virtual_fs::create_dir_all(&staging.join("old")).unwrap();
        let place = temp.path().join("pack");
        virtual_fs::create_dir_all(&place).unwrap();
        let moved = vec![(place.clone(), Some(staging.join("old")))];
        assert!(matches!(
            undo(Error::Cancelled, None, moved, &staging),
            Error::Cancelled
        ));
        assert!(virtual_fs::is_dir(&place) && !virtual_fs::is_dir(&staging));
    }
}
