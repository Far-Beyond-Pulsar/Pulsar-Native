//! The tool's only access to the disk: the build's own folder, the source it was
//! made from, and what the system says about a program.
#![allow(clippy::disallowed_methods)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use memmap2::Mmap;
use source_changes::Sources;

/// What a folder holds.
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

pub fn list(folder: &Path) -> Result<Vec<Entry>> {
    let entries = fs::read_dir(folder).with_context(|| folder.display().to_string())?;
    entries
        .map(|entry| {
            let entry = entry?;
            Ok(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: entry.file_type()?.is_dir(),
            })
        })
        .collect()
}

pub fn read(file: &Path) -> Result<Vec<u8>> {
    fs::read(file).with_context(|| file.display().to_string())
}

pub fn read_text(file: &Path) -> Result<String> {
    fs::read_to_string(file).with_context(|| file.display().to_string())
}

/// The Rust files below `folder`, by their path there.
pub fn sources(folder: &Path) -> Result<Sources> {
    let mut sources = Sources::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(inside) = folders.pop() {
        for entry in list(&folder.join(&inside))? {
            let path = inside.join(&entry.name);
            if entry.is_dir {
                folders.push(path);
            } else if path.extension() == Some(OsStr::new("rs")) {
                let text = read_text(&folder.join(&path))?;
                sources.insert(path, text);
            }
        }
    }
    Ok(sources)
}

/// A file as memory, read only as far as it is looked at.
///
/// # Safety
///
/// As [`Mmap::map`]: nobody may write into the file while it is looked at.
pub unsafe fn map(file: &Path) -> Result<Mmap> {
    let name = || file.display().to_string();
    let open = fs::File::open(file).with_context(name)?;
    // SAFETY: the caller's.
    unsafe { Mmap::map(&open) }.with_context(name)
}

/// Write a file, with the folders to it.
pub fn write(file: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(folder) = file.parent() {
        create(folder)?;
    }
    fs::write(file, bytes).with_context(|| file.display().to_string())
}

pub fn create(folder: &Path) -> Result<()> {
    fs::create_dir_all(folder).with_context(|| folder.display().to_string())
}

/// The same file under a second name, or a copy where a disk has no such thing.
pub fn link(from: &Path, to: &Path) -> Result<()> {
    if fs::hard_link(from, to).is_err() {
        copy(from, to)?;
    }
    Ok(())
}

pub fn copy(from: &Path, to: &Path) -> Result<()> {
    let copied = fs::copy(from, to);
    copied.with_context(|| from.display().to_string())?;
    Ok(())
}

/// Copy a folder with the times of its files, by which Cargo goes.
pub fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    create(to)?;
    for entry in list(from)? {
        let (from, to) = (from.join(&entry.name), to.join(&entry.name));
        if entry.is_dir {
            copy_folder(&from, &to)?;
        } else {
            copy(&from, &to)?;
            let written = fs::metadata(&from)?.modified()?;
            let times = fs::FileTimes::new().set_modified(written);
            fs::File::options()
                .write(true)
                .open(&to)?
                .set_times(times)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn is_file(path: &Path) -> bool {
    path.is_file()
}

/// Remove a folder that this tool made, if it is there.
pub fn remove(folder: &Path) -> Result<()> {
    if folder.exists() {
        fs::remove_dir_all(folder).with_context(|| folder.display().to_string())?;
    }
    Ok(())
}
