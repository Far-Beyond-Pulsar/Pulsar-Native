//! [`MountedFs`]: the filesystem layer that composes the plugin folders over
//! the active provider.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use crate::providers::{FsEntry, FsMetadata, FsProvider, ManifestEntry};
use crate::sync::gate;

use super::*;

/// The active provider with the plugin folders composed over it.
pub struct MountedFs {
    base: Arc<dyn FsProvider>,
}

impl MountedFs {
    pub fn new(base: Arc<dyn FsProvider>) -> Self {
        Self { base }
    }

    /// The provider underneath, which knows no plugin folders.
    pub fn base(&self) -> &Arc<dyn FsProvider> {
        &self.base
    }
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
        refuse(path)?;
        gated(path, || {
            // In a session a save is atomic, so nobody reads half of it.
            if gate::shared(path).is_some() && !self.base.is_remote() {
                self.base.write_file_atomically(path, content)
            } else {
                self.base.write_file(path, content)
            }
        })
    }

    fn write_file_atomically(&self, path: &Path, content: &[u8]) -> Result<()> {
        refuse(path)?;
        gated(path, || self.base.write_file_atomically(path, content))
    }

    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        refuse(path)?;
        gated(path, || self.base.create_file(path, content))
    }

    fn create_executable_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        refuse(path)?;
        gated(path, || self.base.create_executable_file(path, content))
    }

    fn append_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        refuse(path)?;
        gated(path, || self.base.append_file(path, content))
    }

    fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        refuse(to)?;
        gated(to, || match locate(from) {
            Located::Outside | Located::ProjectRoot(_) => self.base.copy(from, to),
            _ => self.copy_out(from, to),
        })
    }

    fn link(&self, from: &Path, to: &Path) -> Result<()> {
        refuse(to)?;
        gated(to, || match locate(from) {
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
        refuse(path)?;
        gate::check(path)?;
        // Writers of a shared file go through `virtual_fs::open_write`, which
        // stages them; anything else is buffered and written whole.
        if gate::shared(path).is_some() {
            return Ok(None);
        }
        self.base.open_write_stream(path)
    }

    fn delete_path(&self, path: &Path) -> Result<()> {
        refuse(path)?;
        gated(path, || self.base.delete_path(path))
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        refuse(from)?;
        refuse(to)?;
        gate::check(from)?;
        gate::check(to)?;
        self.base.rename(from, to)?;
        gate::written(from);
        gate::written(to);
        Ok(())
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
        match locate(path) {
            Located::Outside => self.base.list_dir(path),
            Located::ProjectRoot(packages) => {
                let mut entries: Vec<FsEntry> = self
                    .base
                    .list_dir(path)?
                    .into_iter()
                    .filter(|e| !(e.is_dir && e.name.eq_ignore_ascii_case(PLUGINS_FOLDER)))
                    .collect();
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
        match locate(path) {
            Located::Outside => self.base.manifest(path),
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
