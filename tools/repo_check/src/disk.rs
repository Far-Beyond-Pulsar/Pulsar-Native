//! The tool's only access to the disk: it checks the checkout it is run in.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

use crate::Result;

/// A file's text; bytes that are not UTF-8 are replaced.
pub fn read(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Line endings as the checkers see them, whatever the checkout wrote.
    Ok(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
}

pub fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()).into())
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}

pub fn is_file(path: &Path) -> bool {
    path.is_file()
}

/// Every file under `dir` in name order; `enter` chooses the directories to descend into.
/// A missing `dir` holds no files.
pub fn files(dir: &Path, enter: &dyn Fn(&Path) -> bool) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    if dir.is_dir() {
        walk(dir, enter, &mut found)?;
    }
    found.sort();
    Ok(found)
}

fn walk(dir: &Path, enter: &dyn Fn(&Path) -> bool, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            found.push(path);
        } else if enter(&path) {
            walk(&path, enter, found)?;
        }
    }
    Ok(())
}

/// `path` below `root`, with forward slashes.
pub fn relative(path: &Path, root: &Path) -> Option<String> {
    let parts = path.strip_prefix(root).ok()?.components();
    Some(
        parts
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
    )
}
