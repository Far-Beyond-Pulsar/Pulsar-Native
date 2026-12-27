//! A package's samples: not shown under `plugins/` and not built. A person
//! copies one into the project, where it is theirs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_fs::virtual_fs;

use crate::collisions::project_classes;
use crate::content::CLASS_FILE;
use crate::lock::Lock;
use crate::plan::check_project;
use crate::project::{disk_error, Files};
use crate::snapshot::{class_id, class_name, inspect_folder, join};
use crate::store;
use crate::trust;
use crate::{refused, Context, Result};

/// Where the sample at `path` of the package `id` is copied to, relative to
/// the project.
pub fn sample_destination(id: &str, path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    format!("samples/{id}/{name}")
}

/// Copy the sample at `path` (as the manifest of the package `id` names it)
/// into the project. Nothing that is there is written over.
pub fn copy_sample(ctx: &Context<'_>, project: &Path, id: &str, path: &str) -> Result<PathBuf> {
    check_project(project)?;
    let files = Files::read(project)?;
    let lock: Lock = files.lock_or_empty();
    let Some(package) = lock.get(id) else {
        return refused(format!("the project has no package `{id}`"));
    };
    // A `path` package's samples are the project's own files already.
    if package.path.is_some() {
        return refused(format!("`{id}` is in the project: its samples are too"));
    }
    let folder = package.dir(project);
    if !trust::is_trusted(ctx.remotes.cache(), &folder, &package.sha256) {
        return refused(format!("`{id}` is not downloaded: restore it first"));
    }
    let _lock = store::lock(project)?;
    let snapshot = inspect_folder(ctx, &folder)?;
    if snapshot.sha256 != package.sha256 {
        return refused(format!("the files of `{id}` changed: restore it first"));
    }
    if !snapshot.manifest.samples.iter().any(|s| s.path == path) {
        return refused(format!("`{id}` has no sample `{path}`"));
    }
    let source = join(&folder, path);
    if !virtual_fs::is_dir(&source) {
        return refused(format!("`{id}` has no folder `{path}`"));
    }

    let destination = sample_destination(id, path);
    let target = join(project, &destination);
    for part in [
        project.join("samples"),
        join(project, &format!("samples/{id}")),
    ] {
        if virtual_fs::is_symlink(&part).unwrap_or(false) {
            return refused(format!("{} is a link, not a folder", part.display()));
        }
    }
    if virtual_fs::is_symlink(&target).is_ok() {
        return refused(format!("`{destination}` is there already"));
    }
    let names: Vec<String> = store::files(&source, ctx.limits.files)?
        .into_iter()
        .map(|(name, _, _)| name)
        .collect();

    // A class in the project with the same name or id would be two classes.
    let mut taken = project_classes(project);
    for locked in lock.packages.iter().filter(|p| p.path.is_none()) {
        let folder = locked.dir(project);
        if trust::is_trusted(ctx.remotes.cache(), &folder, &locked.sha256) {
            let other = inspect_folder(ctx, &folder)?;
            taken.extend(
                other
                    .classes
                    .into_iter()
                    .map(|c| (c.name, c.id, format!("{}: {}", locked.id, c.file))),
            );
        }
    }
    for name in &names {
        // With the sample's own folder: the sample may itself be a class.
        let inside = format!("{path}/{name}");
        let Some((class_folder, file)) = inside.rsplit_once('/') else {
            continue;
        };
        if !file.eq_ignore_ascii_case(CLASS_FILE) {
            continue;
        }
        let data =
            virtual_fs::read_file(&join(&source, name)).map_err(|e| disk_error(&source, e))?;
        let new_id = class_id(&data);
        let new_name = class_name(class_folder.rsplit('/').next().unwrap_or(class_folder));
        if let Some((_, _, other)) = taken
            .iter()
            .find(|(n, i, _)| *n == new_name || Some(i) == new_id.as_ref())
        {
            return refused(format!(
                "the sample's class `{name}` has the name or id of the class of `{other}`"
            ));
        }
    }

    let parent = join(project, &format!("samples/{id}"));
    // A folder nothing is at, a link included: a cloned project may bring one,
    // and writing through it would write wherever it leads.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let staging = loop {
        let path = parent.join(format!(
            ".copy-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if virtual_fs::is_symlink(&path).is_err() {
            break path;
        }
    };
    let result = (|| -> Result<()> {
        for name in &names {
            ctx.checkpoint()?;
            let to = join(&staging, name);
            if let Some(dir) = to.parent() {
                virtual_fs::create_dir_all(dir).map_err(|e| disk_error(dir, e))?;
            }
            let data =
                virtual_fs::read_file(&join(&source, name)).map_err(|e| disk_error(&source, e))?;
            virtual_fs::create_file(&to, &data).map_err(|e| disk_error(&to, e))?;
        }
        virtual_fs::rename(&staging, &target).map_err(|e| disk_error(&target, e))
    })();
    if result.is_err() && virtual_fs::is_dir(&staging) {
        let _ = virtual_fs::delete_path(&staging);
    }
    result.map(|()| target)
}
