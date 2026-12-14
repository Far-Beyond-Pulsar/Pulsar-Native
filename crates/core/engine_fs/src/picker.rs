//! The filesystem and selection policy for the editor's path picker.

use crate::{virtual_fs, FsProvider, LocalFsProvider};
use anyhow::{ensure, Context, Result};
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub enum Scope {
    /// Browse the active project provider within this directory.
    Sandboxed(PathBuf),
    /// Browse the machine's physical filesystem.
    Unsandboxed,
}

#[derive(Clone, Debug)]
pub enum Selection {
    /// An empty extension list accepts every file.
    Files(Vec<String>),
    Folders,
    FilesAndFolders,
}

impl Selection {
    pub fn files(extensions: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::Files(extensions.into_iter().map(Into::into).collect())
    }

    pub fn accepts(&self, path: &Path, is_dir: bool) -> bool {
        match self {
            Self::Folders => is_dir,
            Self::FilesAndFolders => true,
            Self::Files(extensions) => {
                !is_dir
                    && (extensions.is_empty()
                        || path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| {
                                extensions.iter().any(|extension| {
                                    let extension = extension.trim_start_matches('.');
                                    !extension.is_empty()
                                        && name
                                            .len()
                                            .checked_sub(extension.len())
                                            .filter(|&start| {
                                                start > 0 && name.as_bytes()[start - 1] == b'.'
                                            })
                                            .and_then(|start| name.get(start..))
                                            .is_some_and(|suffix| {
                                                suffix.eq_ignore_ascii_case(extension)
                                            })
                                })
                            }))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub scope: Scope,
    pub selection: Selection,
    pub start_directory: Option<PathBuf>,
    pub multiple: bool,
}

impl Options {
    pub fn new(scope: Scope, selection: Selection) -> Self {
        Self {
            scope,
            selection,
            start_directory: None,
            multiple: false,
        }
    }
}

/// A session holds the provider it opened with. Filesystem operations are
/// blocking and belong on a worker.
pub struct Browser {
    provider: Arc<dyn FsProvider>,
    root: Option<PathBuf>,
    canonical_root: Option<PathBuf>,
    options: Options,
}

pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
    pub can_open: bool,
    pub selectable: bool,
}

impl Browser {
    pub fn new(options: Options) -> Result<Self> {
        let (provider, root): (Arc<dyn FsProvider>, _) = match &options.scope {
            Scope::Sandboxed(root) => (virtual_fs::provider(), Some(root.clone())),
            Scope::Unsandboxed => (Arc::new(LocalFsProvider::new()), None),
        };
        let canonical_root = root
            .as_ref()
            .filter(|_| !provider.is_remote())
            .map(|root| provider.canonicalize(root))
            .transpose()?;
        Ok(Self {
            provider,
            root,
            canonical_root,
            options,
        })
    }

    pub fn initial_directory(&self) -> Result<PathBuf> {
        self.options
            .start_directory
            .iter()
            .chain(self.root.iter())
            .cloned()
            .chain(std::env::home_dir())
            .chain(std::env::current_dir().ok())
            .find(|path| self.metadata(path).is_ok_and(|metadata| metadata.is_dir))
            .context("No accessible starting folder")
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    fn metadata(&self, path: &Path) -> Result<crate::FsMetadata> {
        if let Some(root) = &self.root {
            let relative = path
                .strip_prefix(root)
                .context("Path is outside the picker root")?;
            ensure!(
                relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
                "Path must stay within the picker root"
            );
            if let Some(canonical_root) = &self.canonical_root {
                let resolved = self.provider.canonicalize(path)?;
                // Mounted paths are returned verbatim by the virtual provider.
                // Physical paths are resolved, including links and junctions.
                ensure!(
                    resolved.starts_with(canonical_root)
                        || (resolved == path && virtual_fs::mount_of(path).is_some()),
                    "Path resolves outside the picker root"
                );
            }
        } else {
            ensure!(path.is_absolute(), "Enter an absolute folder path");
        }
        self.provider.metadata(path)
    }

    pub fn list(&self, directory: &Path) -> Result<Vec<Entry>> {
        ensure!(
            self.metadata(directory)?.is_dir,
            "Choose a folder to browse"
        );
        let mut entries = Vec::new();
        for entry in self.provider.list_dir(directory)? {
            let name = Path::new(&entry.name);
            let mut components = name.components();
            if !matches!(components.next(), Some(Component::Normal(part)) if part == name.as_os_str())
                || components.next().is_some()
            {
                continue;
            }
            let path = directory.join(name);
            // A link may be listed even though the sandbox disallows its target.
            // Remote providers give directory types in the listing. Confirming
            // or navigating will validate the chosen path with the provider.
            let (is_dir, accessible) = if self.provider.is_remote() {
                (entry.is_dir, true)
            } else {
                match self.metadata(&path) {
                    Ok(metadata) => (metadata.is_dir, true),
                    Err(_) => (entry.is_dir, false),
                }
            };
            entries.push(Entry {
                can_open: accessible && is_dir,
                selectable: accessible && self.options.selection.accepts(&path, is_dir),
                path,
                name: entry.name,
                is_dir,
                size: entry.size,
                modified: entry.modified,
            });
        }
        entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));
        Ok(entries)
    }

    pub fn validate(&self, paths: &[PathBuf]) -> Result<()> {
        ensure!(
            !paths.is_empty() && (self.options.multiple || paths.len() == 1),
            "Invalid selection count"
        );
        for path in paths {
            ensure!(
                self.options
                    .selection
                    .accepts(path, self.metadata(path)?.is_dir),
                "The selection does not match the requested file types"
            );
        }
        Ok(())
    }
}
