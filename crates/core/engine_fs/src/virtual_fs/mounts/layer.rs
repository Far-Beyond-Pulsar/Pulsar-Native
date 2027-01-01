//! [`MountedFs`]: the filesystem layer that composes the plugin folders over
//! the active provider.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use crate::providers::{FsAccess, FsEntry, FsMetadata, FsProvider, ManifestEntry};
use crate::sync::gate;

use super::projects::comparable;
use super::*;

/// The active provider with the plugin folders composed over it.
pub struct MountedFs {
    base: Arc<dyn FsProvider>,
}

impl MountedFs {
    pub fn new(base: Arc<dyn FsProvider>) -> Self {
        Self { base }
    }

    /// Where on disk a write to `path` goes when it is a writable package's;
    /// `None` for every other path, an error when it cannot be written at all.
    pub(crate) fn package_write_target(&self, path: &Path) -> Result<Option<PathBuf>> {
        Ok(match write_target(path)? {
            Target::Base => None,
            Target::Package(real) => Some(real),
        })
    }

    /// [`write_target`] as the path to hand the base provider.
    fn real(&self, path: &Path) -> Result<(PathBuf, bool)> {
        Ok(match self.package_write_target(path)? {
            Some(real) => (real, true),
            None => (path.to_path_buf(), false),
        })
    }

    /// The provider underneath, which knows no plugin folders.
    pub fn base(&self) -> &Arc<dyn FsProvider> {
        &self.base
    }
}

fn any_hidden_below(path: &Path) -> bool {
    !is_mounted(path) && !hidden_below(path).is_empty()
}

/// A write to a path the session shares must be allowed first and reported
/// after ([`crate::sync`]).
fn gated(path: &Path, write: impl FnOnce() -> Result<()>) -> Result<()> {
    gate::check(path)?;
    write()?;
    gate::written(path);
    Ok(())
}

fn has_folders(packages: &Packages) -> bool {
    !packages.is_empty() || !tree().folders.is_empty()
}

/// Every folder under a project's `plugins/`: the plugins', then the
/// packages' (a plugin installed after a package was mounted keeps its name).
fn folders(packages: &Packages) -> Vec<(String, Arc<dyn FolderSource>)> {
    let tree = tree();
    let mut out: Vec<(String, Arc<dyn FolderSource>)> = tree
        .folders
        .iter()
        .map(|(name, folder)| (name.clone(), Arc::clone(&folder.source)))
        .collect();
    for (id, folder) in packages.iter() {
        if !tree
            .folders
            .keys()
            .any(|name| name.eq_ignore_ascii_case(id))
        {
            out.push((id.clone(), folder.clone() as Arc<dyn FolderSource>));
        }
    }
    out
}

impl MountedFs {
    /// [`FsProvider::list_dir`] without leaving out the real folders of
    /// writable packages.
    pub(crate) fn list_dir_whole(&self, path: &Path) -> Result<Vec<FsEntry>> {
        if any_hidden_below(path) {
            self.base.list_dir(path)
        } else {
            self.list_dir(path)
        }
    }

    /// Put the mounted file `from` into the project at `to`, a part at a time
    /// when the folder can be read that way.
    fn copy_out(&self, from: &Path, to: &Path) -> Result<()> {
        // A shared file is written whole, atomically (`write_file`). Only a
        // new file is streamed into: opening `to` for that empties it, which
        // would destroy the source when `to` is the very file the mount shows.
        if self.open_read_streams(from) && gate::shared(to).is_none() && !self.base.exists(to)? {
            let mut input = self.open_read(from)?;
            if let Some(mut output) = self.base.open_write_stream(to)? {
                let copied = std::io::copy(&mut input, &mut output).and_then(|_| output.flush());
                drop(output);
                if let Err(error) = copied {
                    // Half a file is worse than none.
                    let _ = self.base.delete_path(to);
                    return Err(error.into());
                }
                // As `write_file` reports one.
                events::emit(to.to_path_buf(), FsChangeKind::Modified);
                return Ok(());
            }
        }
        self.base.write_file(to, &self.read_file(from)?)
    }
}

impl FsProvider for MountedFs {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        match locate(path) {
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => source.read_file(&project, &inner),
            Located::Folder { .. } | Located::PluginsFolder { .. } => Err(not_found(path)),
            _ => self.base.read_file(path),
        }
    }

    fn read_file_prefix(&self, path: &Path, len: usize) -> Result<Vec<u8>> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.read_file_prefix(path, len),
            _ => {
                let mut bytes = Vec::new();
                self.open_read(path)?
                    .take(len as u64)
                    .read_to_end(&mut bytes)?;
                Ok(bytes)
            }
        }
    }

    fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let (path, package) = self.real(path)?;
        let path = path.as_path();
        gated(path, || {
            // In a session a save is atomic, so nobody reads half of it; in a
            // package it also replaces a hard link instead of writing through.
            if package || (gate::shared(path).is_some() && !self.base.is_remote()) {
                self.base.write_file_atomically(path, content)
            } else {
                self.base.write_file(path, content)
            }
        })
    }

    fn write_file_atomically(&self, path: &Path, content: &[u8]) -> Result<()> {
        let (path, _) = self.real(path)?;
        gated(&path, || self.base.write_file_atomically(&path, content))
    }

    fn change_files(&self, write: &[(PathBuf, &[u8])], delete: &[PathBuf]) -> Result<()> {
        let written = write.iter().map(|(path, _)| (path, FsChangeKind::Modified));
        let deleted = delete.iter().map(|path| (path, FsChangeKind::Deleted));
        let mut real = Vec::with_capacity(write.len() + delete.len());
        // As they are called in a package, which the base does not know.
        let mut in_packages = Vec::new();
        for (path, kind) in written.chain(deleted) {
            let (to, package) = self.real(path)?;
            gate::check(&to)?;
            if package {
                in_packages.push((path, kind));
            }
            real.push(to);
        }
        let to_delete = real.split_off(write.len());
        let contents = write.iter().map(|(_, content)| *content);
        let to_write: Vec<(PathBuf, &[u8])> = real.into_iter().zip(contents).collect();
        let result = self.base.change_files(&to_write, &to_delete);
        // After an error too: some of them may be done.
        for path in to_write.iter().map(|(path, _)| path).chain(&to_delete) {
            gate::written(path);
        }
        for (path, kind) in in_packages {
            events::emit(path.clone(), kind);
        }
        result
    }

    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let (path, _) = self.real(path)?;
        gated(&path, || self.base.create_file(&path, content))
    }

    fn create_executable_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        // A content package holds no programs.
        refuse(path)?;
        gated(path, || self.base.create_executable_file(path, content))
    }

    fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let (real, package) = self.real(path)?;
        gated(&real, || {
            if !package {
                return self.base.append_file(&real, content);
            }
            let mut whole = if self.base.exists(&real)? {
                self.base.read_file(&real)?
            } else {
                Vec::new()
            };
            whole.extend_from_slice(content);
            self.base.write_file_atomically(&real, &whole)
        })
    }

    fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let (to, package) = self.real(to)?;
        let to = to.as_path();
        gated(to, || match locate(from) {
            // Into a package, a new file rather than a write into an old one,
            // which may be a hard link to a file outside the package.
            _ if package => self.base.write_file_atomically(to, &self.read_file(from)?),
            Located::Outside | Located::ProjectRoot(_) => self.base.copy(from, to),
            _ => self.copy_out(from, to),
        })
    }

    fn link(&self, from: &Path, to: &Path) -> Result<()> {
        let (to, package) = self.real(to)?;
        let to = to.as_path();
        gated(to, || match locate(from) {
            // A package's file is never shared with one outside it.
            _ if package => self.base.create_file(to, &self.read_file(from)?),
            Located::Outside | Located::ProjectRoot(_) => self.base.link(from, to),
            _ => self.copy_out(from, to),
        })
    }

    fn open_read(&self, path: &Path) -> Result<Box<dyn crate::providers::ReadSeek>> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.open_read(path),
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => source.open_read(&project, &inner),
            _ => Err(not_found(path)),
        }
    }

    fn open_read_streams(&self, path: &Path) -> bool {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.open_read_streams(path),
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => source.open_read_streams(&project, &inner),
            _ => false,
        }
    }

    fn open_disk_file(&self, path: &Path) -> Option<std::fs::File> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.open_disk_file(path),
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => source.open_disk_file(&project, &inner),
            _ => None,
        }
    }

    fn open_write_stream(&self, path: &Path) -> Result<Option<Box<dyn std::io::Write + Send>>> {
        // A package's file is buffered and written whole by `write_file`;
        // `virtual_fs::open_write` streams it into a staging file.
        if self.package_write_target(path)?.is_some() {
            return Ok(None);
        }
        gate::check(path)?;
        // Writers of a shared file go through `virtual_fs::open_write`, which
        // stages them; anything else is buffered and written whole.
        if gate::shared(path).is_some() {
            return Ok(None);
        }
        self.base.open_write_stream(path)
    }

    fn delete_path(&self, path: &Path) -> Result<()> {
        let (path, _) = self.real(path)?;
        gated(&path, || self.base.delete_path(&path))
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let (from, _) = self.real(from)?;
        let (to, _) = self.real(to)?;
        let (from, to) = (from.as_path(), to.as_path());
        gate::check(from)?;
        gate::check(to)?;
        self.base.rename(from, to)?;
        gate::written(from);
        gate::written(to);
        Ok(())
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
        match locate(path) {
            Located::Outside => {
                let mut entries = self.base.list_dir(path)?;
                let hidden = hidden_below(path);
                if !hidden.is_empty() {
                    entries.retain(|e| !hidden.contains(&comparable(&e.name)));
                }
                Ok(entries)
            }
            Located::ProjectRoot(packages) => {
                let mut entries: Vec<FsEntry> = self
                    .base
                    .list_dir(path)?
                    .into_iter()
                    .filter(|e| !(e.is_dir && e.name.eq_ignore_ascii_case(PLUGINS_FOLDER)))
                    .collect();
                let hidden = hidden_below(path);
                entries.retain(|e| !hidden.contains(&comparable(&e.name)));
                if has_folders(&packages) {
                    entries.push(dir_entry(PLUGINS_FOLDER));
                }
                Ok(entries)
            }
            Located::PluginsFolder { packages, .. } => Ok(folders(&packages)
                .iter()
                .map(|(name, _)| dir_entry(name))
                .collect()),
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => source.list_dir(&project, &inner),
            Located::Folder { .. } => Err(not_found(path)),
        }
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        match locate(path) {
            // What already exists needs no creating; anything new in a
            // plugin folder is its owner's to make.
            Located::PluginsFolder { packages, .. } if has_folders(&packages) => Ok(()),
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } if source
                .metadata(&project, &inner)
                .is_some_and(|meta| meta.is_dir) =>
            {
                Ok(())
            }
            Located::Folder {
                writable: Some(_), ..
            } => {
                let (real, _) = self.real(path)?;
                gated(&real, || self.base.create_dir_all(&real))
            }
            Located::PluginsFolder { .. } | Located::Folder { .. } => refuse(path),
            _ => {
                if self.base.exists(path)? {
                    return self.base.create_dir_all(path);
                }
                gated(path, || self.base.create_dir_all(path))
            }
        }
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.exists(path),
            Located::PluginsFolder { packages, .. } => Ok(has_folders(&packages)),
            Located::Folder {
                project,
                inner,
                source,
                ..
            } => Ok(source.is_some_and(|source| source.metadata(&project, &inner).is_some())),
        }
    }

    fn metadata(&self, path: &Path) -> Result<FsMetadata> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.metadata(path),
            Located::PluginsFolder { packages, .. } if has_folders(&packages) => Ok(dir_metadata()),
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => source
                .metadata(&project, &inner)
                .ok_or_else(|| not_found(path)),
            _ => Err(not_found(path)),
        }
    }

    fn access(&self, path: &Path) -> Result<FsAccess> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.access(path),
            _ => {
                self.metadata(path)?;
                Ok(FsAccess {
                    writable: matches!(self.package_write_target(path), Ok(Some(_))),
                    ..FsAccess::READ_ONLY
                })
            }
        }
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.canonicalize(path),
            // Plugin folders are virtual: their paths are their own
            // canonical form.
            _ if self.exists(path)? => Ok(path.to_path_buf()),
            _ => Err(not_found(path)),
        }
    }

    fn is_symlink(&self, path: &Path) -> Result<bool> {
        match locate(path) {
            Located::Outside | Located::ProjectRoot(_) => self.base.is_symlink(path),
            _ => Ok(false),
        }
    }

    fn manifest(&self, path: &Path) -> Result<Vec<ManifestEntry>> {
        let folder_entries =
            |project: &Path, packages: &Packages, prefix: &str| -> Vec<ManifestEntry> {
                let mut out = Vec::new();
                for (name, source) in folders(packages) {
                    let at = join_inner(prefix, &name);
                    out.push(ManifestEntry {
                        path: at.clone(),
                        is_dir: true,
                        size: 0,
                        modified: None,
                    });
                    out.extend(source.manifest(project, "").into_iter().map(|mut entry| {
                        entry.path = format!("{at}/{}", entry.path);
                        entry
                    }));
                }
                out
            };
        let hidden = hidden_below(path);
        let listed = |entry: &ManifestEntry| {
            if hidden.is_empty() {
                return true;
            }
            let at = comparable(&entry.path);
            !hidden.iter().any(|hidden| {
                at.strip_prefix(hidden.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
        };
        match locate(path) {
            Located::Outside => {
                let mut out = self.base.manifest(path)?;
                out.retain(listed);
                Ok(out)
            }
            Located::ProjectRoot(packages) => {
                let mut out: Vec<ManifestEntry> = self
                    .base
                    .manifest(path)?
                    .into_iter()
                    .filter(|entry| {
                        !entry
                            .path
                            .split('/')
                            .next()
                            .is_some_and(|first| first.eq_ignore_ascii_case(PLUGINS_FOLDER))
                    })
                    .filter(listed)
                    .collect();
                if has_folders(&packages) {
                    out.push(ManifestEntry {
                        path: PLUGINS_FOLDER.to_owned(),
                        is_dir: true,
                        size: 0,
                        modified: None,
                    });
                    out.extend(folder_entries(path, &packages, PLUGINS_FOLDER));
                }
                Ok(out)
            }
            Located::PluginsFolder { project, packages } => {
                Ok(folder_entries(&project, &packages, ""))
            }
            Located::Folder {
                project,
                inner,
                source: Some(source),
                ..
            } => Ok(source.manifest(&project, &inner)),
            Located::Folder { .. } => Ok(Vec::new()),
        }
    }

    fn is_remote(&self) -> bool {
        self.base.is_remote()
    }

    fn permits_local_executable_writes(&self) -> bool {
        self.base.permits_local_executable_writes()
    }

    fn label(&self) -> &str {
        self.base.label()
    }
}
