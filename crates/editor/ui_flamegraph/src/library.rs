//! A project's recordings: where they are, what they are called and how they
//! are opened. New recordings are `.pprec` files (`profiling_store`); the
//! earlier SQLite recordings (`.db`) still open, converted into a cached
//! `.pprec` beside them.

// The real disk, not a project provider: see architecture/std-fs-allowed.txt.
#![allow(clippy::disallowed_methods)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use profiling_store::{Progress, Recording};

/// The extension of the earlier SQLite recordings.
pub const LEGACY_EXTENSION: &str = "db";

pub fn recordings_dir(project: &str) -> PathBuf {
    Path::new(project)
        .join(".pulsar")
        .join("profiling")
        .join("flamegraph")
}

/// Where a new recording goes: the project's folder, or the temporary folder
/// without a project.
pub fn new_recording_path(project: Option<&str>) -> io::Result<PathBuf> {
    let dir = match project {
        Some(project) => recordings_dir(project),
        None => std::env::temp_dir().join("pulsar-recordings"),
    };
    std::fs::create_dir_all(&dir)?;
    let name = profiling::database::generate_db_filename();
    let stem = name.strip_suffix(".db").unwrap_or(&name).to_owned();
    let mut path = dir.join(format!("{stem}.{}", profiling_store::EXTENSION));
    // Two recordings within one second must not share a file.
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.{}", profiling_store::EXTENSION));
        n += 1;
    }
    Ok(path)
}

pub fn is_recording(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e == profiling_store::EXTENSION || e == LEGACY_EXTENSION)
}

pub fn is_legacy(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some(LEGACY_EXTENSION)
}

/// The project's recordings, newest first.
pub fn recordings(project: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(recordings_dir(project)) else {
        return Vec::new();
    };
    let mut found: Vec<(Option<std::time::SystemTime>, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|e| (e.metadata().and_then(|m| m.modified()).ok(), e.path()))
        .filter(|(_, path)| is_recording(path))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    found.into_iter().map(|f| f.1).collect()
}

/// Open a recording of either form. Converting an SQLite one reports
/// `progress` and gives `None` if cancelled. Blocking: call off the UI thread.
pub fn open(path: &Path, progress: &Progress) -> Result<Option<Arc<Recording>>, String> {
    let native = if is_legacy(path) {
        match profiling_store::import::open_cached(path, progress)
            .map_err(|e| format!("cannot convert {}: {e}", path.display()))?
        {
            Some(converted) => converted,
            None => return Ok(None),
        }
    } else {
        path.to_owned()
    };
    let recording =
        Recording::open(&native).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    recording
        .load_overview()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(Some(Arc::new(recording)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_of_both_forms_are_listed_newest_first() {
        let project = tempfile::tempdir().unwrap();
        let dir = recordings_dir(&project.path().display().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.db", "b.pprec", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let found = recordings(&project.path().display().to_string());
        let names: Vec<_> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["b.pprec", "a.db"]);
        let a = new_recording_path(Some(&project.path().display().to_string())).unwrap();
        std::fs::write(&a, b"x").unwrap();
        let b = new_recording_path(Some(&project.path().display().to_string())).unwrap();
        assert_ne!(a, b);
    }
}
