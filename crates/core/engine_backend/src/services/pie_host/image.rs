//! The game library's image: a private copy of the built library, loaded and
//! **never unloaded**.
//!
//! The library is a second copy of the engine. Once its code has run, the
//! process holds things that point into it and that nothing can take back:
//! threads it started (its task pools, file watcher and pipeline service;
//! libraries such as `gilrs` start threads with no exit), drop functions of
//! the component types it added to the editor's world, thread-local
//! destructors, event subscriptions and vtables. `FreeLibrary` / `dlclose`
//! would leave every one of them dangling, and joining threads cannot cover
//! the rest. So [`load`] hands out `&'static Library`, which nothing can drop,
//! as `plugin_manager::PermanentLibrary` does for plugins.
//!
//! Each load is of a new copy with a name of its own: a rebuilt game is a new
//! image with fresh statics, and the original stays free for the next build.
//!
//! **Cost**, until the editor exits, per Play of a game with code: one more
//! mapped image (the size of the library) with its statics and idle threads.
//!
//! **Disk:** on Windows a mapped file cannot be removed, so the copies are
//! kept in a folder of their own in the temp directory, and every load first
//! removes those no process has mapped. Elsewhere a copy is removed as soon as
//! it is loaded (the mapping outlives the name).

// Real machine: copies of a build artifact for the OS loader, not project files.
#![allow(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use libloading::Library;

/// How long a copy is left alone whether or not it is mapped: another editor
/// may have written it and not loaded it yet.
const COPY_IDLE: Duration = Duration::from_secs(60);

/// Where the copy of `original` goes. On Windows a folder that holds nothing
/// but copies. Elsewhere beside the original, so libraries it finds relative
/// to itself are still found.
pub(super) fn copy_dir(original: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::temp_dir().join("pulsar-pie")
    } else {
        original.parent().map(Path::to_path_buf).unwrap_or_default()
    }
}

/// Remove the copies in `dir` (Windows' [`copy_dir`]) that have been idle for
/// `min_idle` and that no process has mapped. A mapped one refuses removal.
fn remove_unused_copies(dir: &Path, min_idle: Duration) {
    engine_fs::disk_budget::enforce(
        dir,
        &engine_fs::disk_budget::Budget {
            max_bytes: 0,
            max_entries: 0,
            keep_newest: 0,
            min_idle,
        },
    );
}

/// Copy `original` to a new file in `dir`.
fn copy_into(original: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    static COPIES: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stem = original
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("pie_game");
    let extension = original
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or(std::env::consts::DLL_EXTENSION);
    let copy = dir.join(format!(
        "{stem}_{}_{}_{stamp}.{extension}",
        std::process::id(),
        COPIES.fetch_add(1, Ordering::Relaxed),
    ));
    std::fs::create_dir_all(dir)?;
    std::fs::copy(original, &copy)?;
    // A copy keeps the original's write time, which would make it look idle to
    // another editor's sweep before it is loaded.
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&copy) {
        let _ = file.set_modified(SystemTime::now());
    }
    Ok(copy)
}

/// Load a fresh copy of `original`, made in `dir`, for the life of the
/// process.
///
/// # Safety
/// Loading runs the library's initializers.
pub(super) unsafe fn load(original: &Path, dir: &Path) -> Result<&'static Library, String> {
    if cfg!(target_os = "windows") {
        remove_unused_copies(dir, COPY_IDLE);
    }
    let copy =
        copy_into(original, dir).map_err(|e| format!("Failed to copy the game library: {e}"))?;
    let loaded = Library::new(&copy);
    // Off Windows the mapping does not need the file; a load that failed
    // needs it nowhere.
    if loaded.is_err() || !cfg!(target_os = "windows") {
        let _ = std::fs::remove_file(&copy);
    }
    let library = loaded.map_err(|e| super::loader::explain_load_error(original, &e))?;

    static IMAGES: AtomicU64 = AtomicU64::new(0);
    tracing::info!(
        library = %original.display(),
        images = IMAGES.fetch_add(1, Ordering::Relaxed) + 1,
        "PiE: loaded a game library image; it stays loaded until the editor exits"
    );
    // Leaked on purpose: no owner, so no unload (the module's doc).
    Ok(Box::leak(Box::new(library)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A system library stands in for a built game: a real image the OS
    /// loader maps.
    #[cfg(target_os = "windows")]
    fn stand_in_game(dir: &Path) -> PathBuf {
        let system = std::env::var_os("SystemRoot").expect("SystemRoot");
        let game = dir.join("my_game.dll");
        std::fs::copy(Path::new(&system).join("System32/version.dll"), &game).unwrap();
        game
    }

    fn files(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    /// The lifetime rule: after `load`, whatever the caller does with what it
    /// got, the image stays mapped. Each load is an image of its own, so a
    /// rebuilt game loads fresh, and the original is left free to rebuild.
    #[test]
    #[cfg(target_os = "windows")]
    fn a_loaded_game_library_is_never_unloaded_and_each_load_is_a_new_image() {
        let tmp = tempfile::tempdir().unwrap();
        let game = stand_in_game(tmp.path());
        let copies = tmp.path().join("copies");

        // SAFETY: (test) a system library's initializers.
        let _ = unsafe { load(&game, &copies) }.unwrap();
        // SAFETY: (test) as above.
        let _ = unsafe { load(&game, &copies) }.unwrap();
        assert_eq!(files(&copies).len(), 2);

        // A mapped file cannot be removed: both are still loaded.
        remove_unused_copies(&copies, Duration::ZERO);
        assert_eq!(files(&copies).len(), 2, "an image was unloaded");

        // The next build can replace the original.
        std::fs::remove_file(&game).unwrap();
    }

    #[test]
    fn copies_no_process_has_mapped_are_removed_but_not_new_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("my_game.dll");
        std::fs::write(&original, b"built").unwrap();
        // An old build: its write time must not carry over to the copy.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&original)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        let copies = tmp.path().join("copies");
        let first = copy_into(&original, &copies).unwrap();
        let second = copy_into(&original, &copies).unwrap();
        assert_ne!(first, second);

        remove_unused_copies(&copies, COPY_IDLE);
        assert_eq!(files(&copies).len(), 2, "a copy about to be loaded");
        remove_unused_copies(&copies, Duration::ZERO);
        assert!(files(&copies).is_empty());
    }

    #[test]
    fn a_copy_that_does_not_load_is_not_left_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("my_game.dll");
        std::fs::write(&original, b"not a library").unwrap();
        let copies = tmp.path().join("copies");
        // SAFETY: (test) the file is no library; nothing of it can run.
        assert!(unsafe { load(&original, &copies) }.is_err());
        assert!(files(&copies).is_empty());
    }
}
