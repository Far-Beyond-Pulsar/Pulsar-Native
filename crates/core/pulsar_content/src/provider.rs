//! Serving a pak through `engine_fs::virtual_fs`.
//!
//! Engine code reads project files by path through `virtual_fs` (levels,
//! class definitions, script modules, settings). A packaged game installs a
//! [`ContentFsProvider`]: paths under the content root are looked up in the
//! pak first and fall back to loose files, everything else is the local
//! disk. So one loading path serves the editor, dev builds and shipped
//! games.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use engine_fs::{FsEntry, FsMetadata, FsProvider, LocalFsProvider};

use crate::pak::PakSet;

/// A filesystem with a pak mounted (read-only) at `root`: the local disk, or in
/// a browser the fetched content ([`over`](ContentFsProvider::over)).
pub struct ContentFsProvider {
    root: PathBuf,
    pak: Arc<PakSet>,
    local: Arc<dyn FsProvider>,
}

impl ContentFsProvider {
    pub fn new(root: PathBuf, pak: Arc<PakSet>) -> Self {
        Self::over(root, pak, Arc::new(LocalFsProvider::new()))
    }

    /// The pak over `files` in place of the local disk.
    pub fn over(root: PathBuf, pak: Arc<PakSet>, files: Arc<dyn FsProvider>) -> Self {
        Self {
            root,
            pak,
            local: files,
        }
    }

    /// The content-relative path of `path` when it is under the root
    /// (`Some("")` for the root itself).
    fn rel(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let text = rel.to_string_lossy();
        if text.is_empty() {
            return Some(String::new());
        }
        crate::normalize_rel(&text)
    }

    fn pak_file(&self, path: &Path) -> Option<String> {
        self.rel(path)
            .filter(|rel| !rel.is_empty() && self.pak.contains(rel))
    }

    fn pak_dir(&self, path: &Path) -> Option<String> {
        self.rel(path).filter(|rel| self.pak.contains_dir(rel))
    }
}

impl FsProvider for ContentFsProvider {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        match self.pak_file(path) {
            Some(rel) => Ok(self.pak.read(&rel)?),
            None => self.local.read_file(path),
        }
    }

    /// Packed and loose files are both read a part at a time: the trait's
    /// fallback reads all of a file into memory, and the pak's own containers,
    /// gigabytes each, are loose files under the root.
    fn open_read(&self, path: &Path) -> Result<Box<dyn engine_fs::ReadSeek>> {
        match self.pak_file(path) {
            Some(rel) => Ok(Box::new(self.pak.open_entry(&rel)?)),
            None => self.local.open_read(path),
        }
    }

    fn open_read_streams(&self, path: &Path) -> bool {
        self.pak_file(path).is_some() || self.local.open_read_streams(path)
    }

    /// A packed file is not a file of its own.
    fn open_disk_file(&self, path: &Path) -> Option<std::fs::File> {
        match self.pak_file(path) {
            Some(_) => None,
            None => self.local.open_disk_file(path),
        }
    }

    fn open_write_stream(&self, path: &Path) -> Result<Option<Box<dyn std::io::Write + Send>>> {
        self.local.open_write_stream(path)
    }

    fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.local.write_file(path, content)
    }

    /// What a game saves goes to the disk this way.
    fn write_file_atomically(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.local.write_file_atomically(path, content)
    }

    /// Together, as the disk can: the trait's fallback replaces one at a time.
    fn change_files(&self, write: &[(PathBuf, &[u8])], delete: &[PathBuf]) -> Result<()> {
        if let Some(path) = delete.iter().find(|path| self.pak_file(path).is_some()) {
            anyhow::bail!("{} is packed content and cannot be deleted", path.display());
        }
        self.local.change_files(write, delete)
    }

    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        self.local.create_file(path, content)
    }

    fn delete_path(&self, path: &Path) -> Result<()> {
        if self.pak_file(path).is_some() {
            anyhow::bail!("{} is packed content and cannot be deleted", path.display());
        }
        self.local.delete_path(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.local.rename(from, to)
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
        let mut entries = self.local.list_dir(path).unwrap_or_default();
        if let Some(rel) = self.pak_dir(path) {
            for (name, is_dir, size) in self.pak.list_dir(&rel) {
                if !entries.iter().any(|e| e.name == name) {
                    entries.push(FsEntry {
                        name,
                        is_dir,
                        size,
                        modified: None,
                    });
                }
            }
        } else if entries.is_empty() {
            return self.local.list_dir(path);
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.local.create_dir_all(path)
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        if self.pak_file(path).is_some() || self.pak_dir(path).is_some() {
            return Ok(true);
        }
        self.local.exists(path)
    }

    fn metadata(&self, path: &Path) -> Result<FsMetadata> {
        if let Some(rel) = self.pak_file(path) {
            let len = self.pak.entry(&rel).map_or(0, |e| e.len);
            return Ok(FsMetadata {
                is_dir: false,
                size: len,
                modified: None,
                modified_ns: None,
            });
        }
        if self.pak_dir(path).is_some() {
            return Ok(FsMetadata {
                is_dir: true,
                size: 0,
                modified: None,
                modified_ns: None,
            });
        }
        self.local.metadata(path)
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf> {
        if self.pak_file(path).is_some() || self.pak_dir(path).is_some() {
            return Ok(path.to_path_buf());
        }
        self.local.canonicalize(path)
    }

    fn is_symlink(&self, path: &Path) -> Result<bool> {
        if self.pak_file(path).is_some() || self.pak_dir(path).is_some() {
            return Ok(false);
        }
        self.local.is_symlink(path)
    }

    fn label(&self) -> &str {
        "Game content"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pak::{write_pak_set, ContentKey, PackSettings};

    #[test]
    fn pak_paths_read_from_the_pak_and_others_from_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Content");
        std::fs::create_dir_all(&root).unwrap();
        let files = [("src/classes/A/prefab.json".to_string(), b"{}".to_vec())].into();
        write_pak_set(
            &root,
            &files,
            ContentKey([3; 32]),
            PackSettings::DEV,
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        std::fs::write(root.join("loose.txt"), b"loose").unwrap();
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, b"out").unwrap();

        let fs = ContentFsProvider::new(
            root.clone(),
            Arc::new(PakSet::open(&root, ContentKey([3; 32])).unwrap()),
        );
        assert_eq!(
            fs.read_file(&root.join("src/classes/A/prefab.json"))
                .unwrap(),
            b"{}"
        );
        assert_eq!(fs.read_file(&root.join("loose.txt")).unwrap(), b"loose");
        assert_eq!(fs.read_file(&outside).unwrap(), b"out");
        // What a game keeps on disk while it runs, such as the far cells of a
        // streaming level.
        let kept = tmp.path().join("kept.tmp");
        let mut stream = fs.open_write_stream(&kept).unwrap().unwrap();
        std::io::Write::write_all(&mut stream, b"kept").unwrap();
        drop(stream);
        let mut file = fs.open_disk_file(&kept).unwrap();
        assert_eq!(std::io::read_to_string(&mut file).unwrap(), "kept");
        let packed = root.join("src/classes/A/prefab.json");
        assert!(fs.open_disk_file(&packed).is_none());
        assert!(fs.exists(&root.join("src/classes")).unwrap());
        assert!(fs.metadata(&root.join("src/classes/A")).unwrap().is_dir);
        assert!(!fs.exists(&root.join("src/nothing")).unwrap());
        let names: Vec<String> = fs
            .list_dir(&root)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["game.toc", "game_0000.pak", "loose.txt", "src"]);
        let classes: Vec<(String, bool)> = fs
            .list_dir(&root.join("src/classes"))
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.is_dir))
            .collect();
        assert_eq!(classes, [("A".to_string(), true)]);
    }

    /// A packaged game saves through the provider that serves its pak.
    #[test]
    fn a_game_with_a_pak_saves_to_the_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Content");
        std::fs::create_dir_all(&root).unwrap();
        let files = [("packed.json".to_string(), b"{}".to_vec())].into();
        write_pak_set(
            &root,
            &files,
            ContentKey([3; 32]),
            PackSettings::DEV,
            &mut |_| {},
            &|| false,
        )
        .unwrap();
        let pak = PakSet::open(&root, ContentKey([3; 32])).unwrap();
        let fs = ContentFsProvider::new(root.clone(), Arc::new(pak));

        let [save, old] = ["one.save", "old.save"].map(|name| tmp.path().join(name));
        fs.write_file_atomically(&save, b"first").unwrap();
        fs.write_file_atomically(&save, b"second").unwrap();
        assert_eq!(fs.read_file(&save).unwrap(), b"second");

        fs.write_file(&old, b"old").unwrap();
        fs.change_files(&[(save.clone(), b"third")], std::slice::from_ref(&old))
            .unwrap();
        assert_eq!(fs.read_file(&save).unwrap(), b"third");
        assert!(!fs.exists(&old).unwrap());

        let packed = root.join("packed.json");
        assert!(fs
            .change_files(&[(save.clone(), b"fourth")], &[packed])
            .is_err());
        assert_eq!(fs.read_file(&save).unwrap(), b"third", "nothing was done");
    }
}
