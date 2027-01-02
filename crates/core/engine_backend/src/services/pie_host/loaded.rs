//! The game libraries this editor has loaded. A loaded game library is never
//! unloaded (#2348).
//!
//! The library is a second copy of the engine's crates. Once its code has run,
//! pointers into it are held all over the process: its threads (the task pool,
//! watchers, the gamepad library's force-feedback loop), thread-local
//! destructors registered in the shared `std`, the `inventory` entries it
//! linked into registries in the shared libraries, and the drop code of
//! components the world still holds. Freeing it crashes the editor, as the
//! plugin libraries would (`plugin_manager::PermanentLibrary`).
//!
//! So that Play does not map one more copy each time, a build that has not
//! changed since it was loaded is used again. The game's `static`s then carry
//! over from the last Play of the same build. A rebuilt library (or a new GPU
//! device) is a new copy, and the old one stays mapped until the editor exits.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use libloading::Library;
use parking_lot::Mutex;

use super::loader::{self, EntryPoints};

/// Which build of a library a file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Build {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl Build {
    // Real machine: cargo's output, not a project file.
    #[expect(clippy::disallowed_methods)]
    fn of(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path)
            .map_err(|error| format!("Cannot read the game library {}: {error}", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// One mapped copy. Leaked: nothing may free the library.
struct LoadedGame {
    build: Build,
    /// The device the copy first ran on: what it cached belongs to it.
    device: wgpu::Device,
    /// The connected library's entry points, or why it cannot be used.
    entry: Result<EntryPoints, String>,
    _library: Library,
}

static LOADED: Mutex<Vec<&'static LoadedGame>> = Mutex::new(Vec::new());

/// The copies this process made and has not removed: the ones mapped, and the
/// ones made ahead of their load. A sweep leaves them alone, however old.
/// Never held while another lock is taken.
static IN_USE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A game library made ready to load: the part of a load that is disk work
/// and needs no particular thread. A build is tens of megabytes to copy, so
/// the editor does it in the build's task, not where the game starts (#2789).
pub struct PieLibraryCopy {
    /// The build's own file.
    dylib_path: PathBuf,
    build: Build,
    /// The file to load, until a load takes it. `None` when the build was
    /// already loaded. Removed on drop if nothing loaded it.
    copy: Mutex<Option<PathBuf>>,
}

impl PieLibraryCopy {
    /// Copies the build at `dylib_path`, unless it is loaded already.
    pub fn new(dylib_path: &Path) -> Result<Self, String> {
        let build = Build::of(dylib_path)?;
        let loaded = LOADED.lock().iter().any(|game| game.build == build);
        let copy = if loaded {
            None
        } else {
            Some(copy_to_load(dylib_path)?)
        };
        Ok(Self {
            dylib_path: dylib_path.to_path_buf(),
            build,
            copy: Mutex::new(copy),
        })
    }

    /// The file to load and the build it holds: the copy made ahead, or a new
    /// one when there is none (the same build on another GPU device) or
    /// another editor's sweep removed it. A new copy is of the build's file as
    /// it is now, which may have been rebuilt since.
    // std::fs allowed: this module's own copies of build artifacts
    #[expect(clippy::disallowed_methods)]
    fn take_file(&self) -> Result<(PathBuf, Build), String> {
        match self.copy.lock().take().filter(|copy| copy.exists()) {
            Some(copy) => Ok((copy, self.build.clone())),
            None => {
                let build = Build::of(&self.dylib_path)?;
                Ok((copy_to_load(&self.dylib_path)?, build))
            }
        }
    }
}

impl Drop for PieLibraryCopy {
    fn drop(&mut self) {
        if let Some(copy) = self.copy.get_mut().take() {
            remove(&copy);
        }
    }
}

/// The entry points of the game library `ready`, loading a copy of it unless
/// this same build already runs on `device`.
///
/// # Safety
/// As for [`super::PieHost::load`]: the library is loaded and its code runs.
pub(super) unsafe fn entry_points(
    ready: &PieLibraryCopy,
    device: &wgpu::Device,
) -> Result<EntryPoints, String> {
    let mut loaded = LOADED.lock();
    if let Some(game) = loaded
        .iter()
        .find(|game| game.build == ready.build && game.device == *device)
    {
        tracing::info!("PiE: the game library is unchanged; using the loaded copy");
        return game.entry.clone();
    }

    let (copy, build) = ready.take_file()?;
    // SAFETY: loading runs the library's initializers; it is the project's own
    // game, built by the editor's Play build.
    let library = match unsafe { Library::new(&copy) } {
        Ok(library) => library,
        Err(error) => {
            remove(&copy);
            return Err(loader::explain_load_error(&ready.dylib_path, &error));
        }
    };
    // SAFETY: the library is kept for the rest of the process (below), so what
    // is resolved from it and what it is handed stay valid.
    let entry = unsafe { connect(&library) };
    loaded.push(Box::leak(Box::new(LoadedGame {
        build,
        device: device.clone(),
        entry: entry.clone(),
        _library: library,
    })));
    if loaded.len() > 1 {
        tracing::info!(
            copies = loaded.len(),
            "PiE: earlier builds of the game stay loaded until the editor exits"
        );
    }
    entry
}

/// Joins a new copy to this process and resolves what the editor calls. Of a
/// library of another version nothing but its version is called.
unsafe fn connect(library: &Library) -> Result<EntryPoints, String> {
    // First: what the runtimes hand over has the layout of this version.
    // SAFETY: `library` is a game library that is never unloaded (the caller
    // leaks it). The other two calls run only once the version check has
    // passed, so its symbols have this ABI's types.
    unsafe {
        loader::check_abi_version(library)?;
        loader::attach_host_runtimes(library)?;
        loader::resolve_entry_points(library)
    }
}

/// The file to load: a copy under a name of its own, never the build's file.
/// Cargo must be able to replace that file while this one is mapped, and the
/// system loader hands back an already loaded library for a name it knows.
///
/// On Windows the copy goes to the temp directory. Elsewhere it goes beside
/// the original, so the paths the library searches its dependencies on stay
/// the same. Earlier copies nothing maps any more are removed first.
// std::fs allowed: a copy of a build artifact (libloading needs a real path), not a project file
#[expect(clippy::disallowed_methods)]
fn copy_to_load(dylib_path: &Path) -> Result<PathBuf, String> {
    let dir = if cfg!(target_os = "windows") {
        std::env::temp_dir()
    } else {
        dylib_path
            .parent()
            .map_or_else(std::env::temp_dir, Path::to_path_buf)
    };
    let part = |part: Option<&std::ffi::OsStr>, or: &str| {
        part.and_then(|s| s.to_str()).unwrap_or(or).to_owned()
    };
    let stem = part(dylib_path.file_stem(), "pie_game");
    let extension = part(dylib_path.extension(), std::env::consts::DLL_EXTENSION);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    sweep_copies(&dir, &stem, &extension, now);
    let copy = dir.join(format!("{stem}_{}.{extension}", now.as_nanos()));
    IN_USE.lock().push(copy.clone());
    if let Err(error) = std::fs::copy(dylib_path, &copy) {
        // A full disk leaves part of a file.
        remove(&copy);
        return Err(format!(
            "Failed to copy the game library {} to {} to load it: {error}",
            dylib_path.display(),
            copy.display()
        ));
    }
    Ok(copy)
}

/// Removes the copies of `stem` in `dir` made more than a minute before `now`
/// (a newer one may be another editor's, about to be loaded), except this
/// process's own that are mapped or waiting to be. Windows also refuses to
/// delete one another process has mapped, which stays for a later Play.
// std::fs allowed: this module's own copies of build artifacts
#[expect(clippy::disallowed_methods)]
fn sweep_copies(dir: &Path, stem: &str, extension: &str, now: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let path = entry.path();
        if name
            .to_str()
            .is_some_and(|name| is_old_copy(name, stem, extension, now))
            && !IN_USE.lock().contains(&path)
        {
            remove(&path);
        }
    }
}

/// Whether `name` is `<stem>_<nanoseconds>.<extension>` from over a minute ago.
fn is_old_copy(name: &str, stem: &str, extension: &str, now: Duration) -> bool {
    let Some(stamp) = name
        .strip_prefix(stem)
        .and_then(|rest| rest.strip_prefix('_'))
        .and_then(|rest| rest.strip_suffix(extension))
        .and_then(|rest| rest.strip_suffix('.'))
    else {
        return false;
    };
    // Nanoseconds since 1970: long, so a library named `game_2` is not taken.
    stamp.len() >= 18
        && stamp.bytes().all(|b| b.is_ascii_digit())
        && stamp
            .parse::<u128>()
            .is_ok_and(|made| now.as_nanos().saturating_sub(made) > 60_000_000_000)
}

// std::fs allowed: this module's own copies of build artifacts
#[expect(clippy::disallowed_methods)]
fn remove(copy: &Path) {
    let _ = std::fs::remove_file(copy);
    IN_USE.lock().retain(|held| held != copy);
}

#[cfg(test)]
#[expect(clippy::disallowed_methods)] // real files, as the loader uses them
mod tests {
    use super::*;
    use std::fmt::Write as _;

    const NOW: Duration = Duration::from_secs(1_800_000_000);

    fn copy_name(age: Duration) -> String {
        format!("game_{}.dll", (NOW - age).as_nanos())
    }

    #[test]
    fn only_old_copies_of_this_library_are_swept() {
        let old = copy_name(Duration::from_secs(120));
        assert!(is_old_copy(&old, "game", "dll", NOW));
        let fresh = copy_name(Duration::from_secs(5));
        assert!(!is_old_copy(&fresh, "game", "dll", NOW), "maybe loading");
        for other in ["game.dll", "game_2.dll", "game_play.dll", &old[1..]] {
            assert!(!is_old_copy(other, "game", "dll", NOW), "{other}");
        }
        assert!(!is_old_copy(&old, "gam", "dll", NOW));
        assert!(!is_old_copy(&old, "game", "so", NOW));
    }

    #[test]
    fn a_copy_has_its_own_name_and_sweeps_the_old_ones() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join(copy_name(Duration::from_secs(120)));
        std::fs::write(&old, b"old").unwrap();
        let other = dir.path().join("game_notes.txt");
        std::fs::write(&other, b"keep").unwrap();
        sweep_copies(dir.path(), "game", "dll", NOW);
        assert!(!old.exists());
        assert!(other.exists());
    }

    #[test]
    fn a_library_that_cannot_be_copied_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let dylib = dir.path().join("absent_game.dll");
        let error = copy_to_load(&dylib).unwrap_err();
        assert!(error.contains(&dylib.display().to_string()), "{error}");
        assert!(error.contains("os error"), "{error}");
    }

    #[test]
    fn a_copy_made_ahead_is_removed_if_nothing_loads_it() {
        let dir = tempfile::tempdir().unwrap();
        let dylib = dir.path().join("made_ahead.dll");
        std::fs::write(&dylib, b"not loaded by this test").unwrap();
        let ready = PieLibraryCopy::new(&dylib).unwrap();
        let copy = ready.copy.lock().clone().expect("copied ahead");
        assert_ne!(copy, dylib);
        assert!(copy.exists());
        drop(ready);
        assert!(!copy.exists(), "nothing maps it");
        assert!(dylib.exists(), "the build's own file stays");
    }

    #[test]
    fn a_copy_waiting_to_be_loaded_is_not_swept_however_old() {
        let dir = tempfile::tempdir().unwrap();
        let dylib = dir.path().join("waiting.dll");
        std::fs::write(&dylib, b"not loaded by this test").unwrap();
        let ready = PieLibraryCopy::new(&dylib).unwrap();
        let copy = ready.copy.lock().clone().expect("copied ahead");
        let later = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            + Duration::from_secs(120);
        sweep_copies(copy.parent().unwrap(), "waiting", "dll", later);
        assert!(copy.exists(), "another Play must not take it away");
        drop(ready);
        assert!(!copy.exists());
    }

    #[test]
    fn a_copy_made_again_is_known_by_the_build_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let dylib = dir.path().join("made_again.dll");
        std::fs::write(&dylib, b"one").unwrap();
        let ready = PieLibraryCopy::new(&dylib).unwrap();
        // Another editor swept the copy, and cargo has built again since.
        std::fs::remove_file(ready.copy.lock().as_ref().unwrap()).unwrap();
        std::fs::write(&dylib, b"rebuilt").unwrap();
        let (copy, build) = ready.take_file().unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"rebuilt");
        assert_eq!(build, Build::of(&dylib).unwrap());
        remove(&copy);
    }

    /// Every other entry point of the library ends the process.
    #[test]
    fn a_library_of_another_version_is_asked_only_for_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let build = |version: u64| {
            let name = |symbol: &[u8]| {
                let symbol = symbol.strip_suffix(b"\0").unwrap_or(symbol);
                String::from_utf8(symbol.to_vec()).unwrap()
            };
            let mut code = format!(
                "#[no_mangle] pub extern \"C\" fn {}() -> u64 {{ {version} }}\n",
                name(pulsar_pie_abi::SYM_ABI_VERSION)
            );
            for symbol in [
                parking_lot_core::ATTACH_SYMBOL.as_bytes(),
                helio_core::runtime::ATTACH_SYMBOL.as_bytes(),
                engine_fs::virtual_fs::mounts::ATTACH_SYMBOL.as_bytes(),
                pulsar_pie_abi::SYM_INIT,
            ] {
                let symbol = name(symbol);
                let _ = writeln!(
                    code,
                    "#[no_mangle] pub extern \"C\" fn {symbol}() {{ std::process::abort() }}"
                );
            }
            let source = dir.path().join(format!("v{version}.rs"));
            let library = dir
                .path()
                .join(format!("v{version}.{}", std::env::consts::DLL_EXTENSION));
            std::fs::write(&source, code).unwrap();
            let rustc = std::process::Command::new("rustc")
                .args(["--edition=2021", "--crate-type=cdylib", "-o"])
                .args([&library, &source])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&rustc.stderr);
            assert!(rustc.status.success(), "{said}");
            library
        };
        let current = pulsar_pie_abi::PIE_ABI_VERSION;
        for (version, advice) in [
            (current - 1, "Rebuild the project"),
            (current + 1, "Update"),
        ] {
            // SAFETY: the library just built has no initializers of its own.
            let library = unsafe { Library::new(build(version)) }.unwrap();
            // SAFETY: as above; it is kept until the end of the test.
            let refused = unsafe { connect(&library) }.err().expect("refused");
            assert!(refused.contains(&format!("v{version}")), "{refused}");
            assert!(refused.contains(advice), "{refused}");
        }
    }

    #[test]
    fn a_rebuilt_library_is_another_build() {
        let dir = tempfile::tempdir().unwrap();
        let dylib = dir.path().join("game.dll");
        std::fs::write(&dylib, b"one").unwrap();
        let first = Build::of(&dylib).unwrap();
        assert_eq!(first, Build::of(&dylib).unwrap(), "unchanged: reused");
        std::fs::write(&dylib, b"rebuilt").unwrap();
        assert_ne!(first, Build::of(&dylib).unwrap());
        assert!(Build::of(&dir.path().join("absent.dll")).is_err());
    }
}
