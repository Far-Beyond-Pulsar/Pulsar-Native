//! Project-owned temporary data shared by AI chat and Project Settings.

use std::{
    io,
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{Duration, SystemTime},
};

use anyhow::Result;

use crate::providers::{FsMetadata, FsProvider, LocalFsProvider};

pub const SCRATCH: &str = "ai_scratch";
pub const MEMORIES: &str = "ai_memories";
pub const OLD_FILES: Duration = Duration::from_secs(30 * 24 * 60 * 60);

static PROJECT_TEMP_IO: Mutex<()> = Mutex::new(());

pub fn lock() -> MutexGuard<'static, ()> {
    PROJECT_TEMP_IO
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Cache,
    Memories,
    Scratch,
}

impl Area {
    pub const ALL: [Self; 3] = [Self::Cache, Self::Memories, Self::Scratch];

    pub fn title(self) -> &'static str {
        match self {
            Self::Cache => "Project caches",
            Self::Memories => "AI memories",
            Self::Scratch => "Chat scratch folders",
        }
    }

    fn directories(self) -> &'static [&'static str] {
        match self {
            Self::Cache => &["cache", "thumbnails", "tab_previews"],
            Self::Memories => &[MEMORIES],
            Self::Scratch => &[SCRATCH],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub area: Area,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub old_bytes: u64,
    pub files: usize,
}

pub fn inventory(project: &Path) -> Result<Vec<Entry>> {
    let _guard = lock();
    let cutoff = SystemTime::now() - OLD_FILES;
    let base = project.join(".pulsar");
    let mut entries = Vec::new();
    if !directory_exists(&base)? {
        return Ok(entries);
    }
    for area in Area::ALL {
        for name in area.directories() {
            let path = base.join(name);
            if !directory_exists(&path)? {
                continue;
            }
            if area == Area::Scratch {
                for item in LocalFsProvider::new().list_dir(&path)? {
                    let child = path.join(&item.name);
                    if directory_exists(&child)? {
                        entries.push(measure(area, item.name, &child, cutoff)?);
                    }
                }
            } else {
                entries.push(measure(area, (*name).to_string(), &path, cutoff)?);
            }
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// Clear only a declared area. A scratch folder can also be selected individually.
pub fn clear(project: &Path, area: Area, chat: Option<&str>, old_only: bool) -> Result<()> {
    let _guard = lock();
    let base = project.join(".pulsar");
    if !directory_exists(&base)? {
        return Ok(());
    }
    let cutoff = SystemTime::now() - OLD_FILES;
    let mut failure = None;
    for name in area.directories() {
        let root = base.join(name);
        if !directory_exists(&root)? {
            continue;
        }
        let root = match chat {
            Some(chat) if area == Area::Scratch => root.join(file_name(chat)?),
            _ => root,
        };
        visit(&root, &mut |path, metadata| {
            // The live project file index and its SQLite sidecars are held open.
            if area == Area::Cache && is_live_index(path) {
                return Ok(());
            }
            if !old_only || is_old(metadata, cutoff) {
                if let Err(error) = LocalFsProvider::new().remove_file_only(path) {
                    if !is_missing(&error) && failure.is_none() {
                        failure =
                            Some(error.context(format!("Could not remove {}", path.display())));
                    }
                }
            }
            Ok(())
        })?;
    }
    failure.map_or(Ok(()), Err)
}

fn is_live_index(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some("files.db" | "files.db-wal" | "files.db-shm" | "files.db-journal")
    )
}

fn measure(area: Area, name: String, path: &Path, cutoff: SystemTime) -> Result<Entry> {
    let mut entry = Entry {
        area,
        name,
        path: path.to_path_buf(),
        bytes: 0,
        old_bytes: 0,
        files: 0,
    };
    visit(path, &mut |path, metadata| {
        entry.files += 1;
        entry.bytes = entry.bytes.saturating_add(metadata.size);
        if is_old(metadata, cutoff) && !(area == Area::Cache && is_live_index(path)) {
            entry.old_bytes = entry.old_bytes.saturating_add(metadata.size);
        }
        Ok(())
    })?;
    Ok(entry)
}

fn is_old(metadata: &FsMetadata, cutoff: SystemTime) -> bool {
    metadata
        .modified
        .and_then(|modified| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(modified)))
        .is_some_and(|modified| modified < cutoff)
}

pub fn is_missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn visit(path: &Path, file: &mut impl FnMut(&Path, &FsMetadata) -> Result<()>) -> Result<()> {
    let metadata = match unlinked_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_missing(&error) => return Ok(()),
        Err(error) => return Err(error),
    };
    if let Some(metadata) = metadata {
        if metadata.is_dir {
            for entry in LocalFsProvider::new().list_dir(path)? {
                visit(&path.join(entry.name), file)?;
            }
        } else {
            file(path, &metadata)?;
        }
    }
    Ok(())
}

fn unlinked_metadata(path: &Path) -> Result<Option<FsMetadata>> {
    let local = LocalFsProvider::new();
    if local.is_symlink(path)? {
        return Ok(None);
    }
    local.metadata(path).map(Some)
}

fn directory_exists(path: &Path) -> Result<bool> {
    match unlinked_metadata(path) {
        Ok(metadata) => Ok(metadata.is_some_and(|metadata| metadata.is_dir)),
        Err(error) if is_missing(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn file_name(name: &str) -> Result<&str> {
    let mut components = Path::new(name).components();
    if !name.is_empty()
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.ends_with([' ', '.'])
        && matches!(components.next(), Some(Component::Normal(part)) if part == name)
        && components.next().is_none()
    {
        Ok(name)
    } else {
        anyhow::bail!("Expected a plain file name.")
    }
}

/// Resolve and optionally create an AI-only directory without following links.
pub fn ai_directory(project: &Path, chat: Option<&str>, create: bool) -> Result<PathBuf> {
    let base = project.join(".pulsar");
    let area = base.join(if chat.is_some() { SCRATCH } else { MEMORIES });
    let mut directories = vec![base, area];
    if let Some(chat) = chat {
        directories.push(directories[1].join(file_name(chat)?));
    }
    for path in &directories {
        if create && !directory_exists(path)? {
            LocalFsProvider::new().create_dir_all(path)?;
        }
        if !directory_exists(path)? {
            return Err(
                io::Error::new(io::ErrorKind::NotFound, "AI folder is unavailable.").into(),
            );
        }
    }
    Ok(directories.pop().expect("AI folder path"))
}

pub fn regular_file(path: &Path) -> Result<FsMetadata> {
    unlinked_metadata(path)?
        .filter(|metadata| !metadata.is_dir)
        .ok_or_else(|| anyhow::anyhow!("Expected a regular file."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn age_cleanup_preserves_recent_files_and_other_chat_folders() {
        let project = tempfile::tempdir().unwrap();
        let first = ai_directory(project.path(), Some("chat-first"), true).unwrap();
        let second = ai_directory(project.path(), Some("chat-second"), true).unwrap();
        let memory = ai_directory(project.path(), None, true).unwrap();
        for folder in [&first, &second, &memory] {
            let file = fs::File::create(folder.join("old.md")).unwrap();
            file.set_len(5).unwrap();
            file.set_modified(SystemTime::now() - OLD_FILES - Duration::from_secs(60))
                .unwrap();
        }
        fs::write(first.join("new.md"), b"new").unwrap();

        let entries = inventory(project.path()).unwrap();
        let first_entry = entries
            .iter()
            .find(|entry| entry.name == "chat-first")
            .unwrap();
        assert_eq!(
            (first_entry.bytes, first_entry.old_bytes, first_entry.files),
            (8, 5, 2)
        );
        clear(project.path(), Area::Scratch, Some("chat-first"), true).unwrap();
        assert!(!first.join("old.md").exists());
        assert!(first.join("new.md").exists());
        assert!(second.join("old.md").exists());
        assert!(memory.join("old.md").exists());
    }

    #[test]
    fn cache_cleanup_preserves_the_live_index_and_project_files() {
        let project = tempfile::tempdir().unwrap();
        let cache = project.path().join(".pulsar/cache");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("files.db"), b"index").unwrap();
        fs::write(cache.join("derived.bin"), b"cache").unwrap();
        fs::write(project.path().join("asset.txt"), b"asset").unwrap();
        clear(project.path(), Area::Cache, None, false).unwrap();
        assert!(cache.join("files.db").exists());
        assert!(!cache.join("derived.bin").exists());
        assert!(project.path().join("asset.txt").exists());
    }
}
