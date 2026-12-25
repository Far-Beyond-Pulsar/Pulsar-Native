//! The source of a game, and what an edit of it changes.

use std::path::{Path, PathBuf};

use engine_fs::{virtual_fs, FsMetadata};
pub use source_changes::{compare, Change, Sources};

/// Read the Rust files below `folder`.
pub fn read(folder: &Path) -> anyhow::Result<Sources> {
    let mut sources = Sources::new();
    for (path, _) in rust_files(folder)? {
        let name = path.strip_prefix(folder).unwrap_or(&path).to_owned();
        sources.insert(name, virtual_fs::read_to_string(&path)?);
    }
    Ok(sources)
}

/// The Rust files below `folder`, and what the file system says about each.
pub(crate) fn rust_files(folder: &Path) -> anyhow::Result<Vec<(PathBuf, FsMetadata)>> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in virtual_fs::list_dir(&folder)? {
            let path = folder.join(entry.name);
            if entry.is_dir {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let about = virtual_fs::metadata(&path)?;
                files.push((path, about));
            }
        }
    }
    Ok(files)
}
