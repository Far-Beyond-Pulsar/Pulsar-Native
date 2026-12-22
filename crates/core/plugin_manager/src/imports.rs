//! Why the operating system would not load a plugin library, in words.
//!
//! A plugin library is not rejected for its API version when `LoadLibraryExW` fails: the
//! operating system resolves the library's imports first, before any code of it (or of the
//! engine's version gate) runs. A plugin imports the shared libraries (`helio_dylib.dll`,
//! `scenedb_api-<hash>.dll`, ...) by file name and its Rust symbols by mangled name, and both
//! change whenever the shared libraries are rebuilt from another dependency graph: the file
//! name of a library of a package outside the workspace carries a hash of that graph, and the
//! symbols carry the hash of their crate. None of that is the plugin API version. So a plugin
//! built yesterday does not load beside a shared library rebuilt today, and the OS says only
//! "LoadLibraryExW failed". [`explain`] reads the plugin's import table and says which library
//! it asked for that is not there, and what to run.

// The real disk, not a project provider: see architecture/std-fs-allowed.txt.
#![allow(clippy::disallowed_methods)]

use std::path::Path;

use pulsar_library_image::{import_slots, imported_libraries, MissingSymbols, Provided};

/// Whether `name` is a library of the operating system (found by the loader without help).
fn is_system_library(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("api-ms-win-")
        || lower.starts_with("ext-ms-")
        || std::env::var_os("SystemRoot")
            .map(|root| Path::new(&root).join("System32").join(&lower).is_file())
            .unwrap_or(false)
}

/// What is wrong with the imports of the plugin image `bytes`, given the directories the loader
/// finds its libraries in (`pulsar_library_image::diagnose`).
pub fn diagnose(bytes: &[u8], places: &[std::path::PathBuf]) -> (Vec<String>, Vec<MissingSymbols>) {
    pulsar_library_image::diagnose(bytes, |name| {
        if is_system_library(name) {
            return Provided::System;
        }
        match places
            .iter()
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
        {
            None => Provided::Absent,
            Some(file) => std::fs::read(file).map_or(Provided::Unread, Provided::File),
        }
    })
}

/// What to tell the person when the library at `path` would not load: the libraries it imports
/// that are in none of the places the loader looks, the symbols it imports that a library there
/// does not export, and what to run.
pub fn explain(path: &Path, os_message: &str) -> String {
    explain_load(path, path, os_message)
}

/// [`explain`] for a plugin `original` that was loaded from `loaded` (a renamed copy, see
/// [`compat_copy`], or the plugin itself).
pub fn explain_load(original: &Path, loaded: &Path, os_message: &str) -> String {
    let mut places: Vec<std::path::PathBuf> = Vec::new();
    places.extend(original.parent().map(Path::to_path_buf));
    places.extend(
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
    );
    let bytes = std::fs::read(loaded).ok();
    let (absent, stale) = bytes
        .as_deref()
        .map(|b| diagnose(b, &places))
        .unwrap_or_default();
    explain_with(original, loaded, os_message, &absent, &stale)
}

fn explain_with(
    original: &Path,
    loaded: &Path,
    os_message: &str,
    absent: &[String],
    stale: &[MissingSymbols],
) -> String {
    let plugin = original.file_name().map_or_else(
        || original.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let advice = "The plugin was built against other shared libraries than the ones installed with this engine. Those are rebuilt whenever their code or dependency graph changes, not only when the plugin API does, so plugins and engine must be built together: run `just plugins` (or `cargo run -p plugin_builder -- --release --out <repository root>`: a bare `cargo run -p plugin_builder --release` builds only the tool, which then builds the plugins in debug), then start the editor from the repository root as target/release/pulsar_engine.exe (a plain `cargo run` rebuilds it with another feature set that the plugin libraries no longer match), or reinstall the plugins from the Hub. An editor built with every plugin linked (`just build-linked`, `--features link-plugins`) needs no plugin libraries for the plugins it links, and skips their libraries; only a plugin that exists as a library alone needs rebuilding.";
    let mut out = format!("{os_message}.");
    for library in stale {
        out.push_str(&format!(
            " Plugin {plugin} imports symbol {} from {} which that library no longer exports{}.",
            library.first[0],
            library.library,
            match library.total {
                1 => String::new(),
                n => format!(" (and {} more: {})", n - 1, library.first[1..].join(", ")),
            }
        ));
    }
    if !absent.is_empty() {
        out.push_str(&format!(
            " The plugin imports {} which is not installed beside the engine.",
            absent.join(", ")
        ));
    }
    if loaded != original {
        out.push_str(&format!(
            " It was loaded from a renamed copy ({}) made for this engine's libraries; a copy is remade when the plugin, the engine or any shared library it imports changes.",
            loaded.display()
        ));
    }
    out.push(' ');
    out.push_str(advice);
    out
}

// ── The fuzzy renamer ──────────────────────────────────────────────────────────────────────────────────
//
// A shared library of a package outside the workspace is built under a file name with a hash of its
// dependency graph (`scenedb_api-<16 hex>.dll`), and the plugins built against it import that name.
// The name is the only thing that changes when the graph does: the library's own symbols are the same,
// so a plugin built against yesterday's build runs against today's, but the OS finds no library of the
// old name. Rebuilding every plugin for a file name is the cost this removes: the engine knows which
// file it linked itself, so it loads a copy of the plugin whose import of the old name names that file.
// (Until the library has a stable file name, which is the fix for future builds.)

/// The stem of a hash-named library (`scenedb_api` of `scenedb_api-0123456789abcdef.dll`).
pub fn hashed_stem(name: &str) -> Option<&str> {
    let base = name
        .strip_suffix(".dll")
        .or_else(|| name.strip_suffix(".DLL"))?;
    let (stem, hash) = base.rsplit_once('-')?;
    (hash.len() == 16
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && !stem.is_empty())
    .then_some(stem)
}

/// The stem of a library file name, hashed or not (`scenedb_api` of `scenedb_api.dll` and of
/// `scenedb_api-0123456789abcdef.dll`), so a plugin built against a hash-named library meets the
/// stable name the library has now.
fn library_stem(name: &str) -> Option<&str> {
    hashed_stem(name).or_else(|| {
        name.strip_suffix(".dll")
            .or_else(|| name.strip_suffix(".DLL"))
    })
}

/// One rename the renamer made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

/// `bytes` of a plugin library with each import of a hash-named library the engine does not have
/// renamed to the same library's name in `available` (the libraries the engine itself imports), and
/// what was renamed. `None` when nothing needed renaming or a name cannot be written in place.
pub fn rename_hashed_imports(bytes: &[u8], available: &[String]) -> Option<(Vec<u8>, Vec<Rename>)> {
    let slots = import_slots(bytes)?;
    let mut patched = bytes.to_vec();
    let mut renames = Vec::new();
    for (name, at) in slots {
        let Some(stem) = hashed_stem(&name) else {
            continue;
        };
        if available
            .iter()
            .any(|have| have.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let Some(to) = available
            .iter()
            .find(|have| library_stem(have) == Some(stem))
        else {
            continue;
        };
        // The name is a NUL-terminated string in place; a shorter one fits, a longer one does not.
        if to.len() > name.len() {
            continue;
        }
        patched[at..at + name.len()].fill(0);
        patched[at..at + to.len()].copy_from_slice(to.as_bytes());
        renames.push(Rename {
            from: name,
            to: to.clone(),
        });
    }
    (!renames.is_empty()).then_some((patched, renames))
}

/// The libraries the running engine imports (the ones it linked, by file name).
fn host_imports() -> Vec<String> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| std::fs::read(exe).ok())
        .and_then(|bytes| imported_libraries(&bytes))
        .unwrap_or_default()
}

/// A digest of the engine's own imported-libraries set and of each shared library it imports that
/// is installed beside it (file name, size, modification time): what a renamed copy of a plugin
/// depends on besides the plugin.
pub fn host_fingerprint() -> [u8; 32] {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    libraries_fingerprint(exe_dir.as_deref(), &host_imports())
}

/// [`host_fingerprint`] of the libraries `names` in `dir`.
pub fn libraries_fingerprint(dir: Option<&Path>, names: &[String]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let mut names = names.to_vec();
    names.sort();
    for name in names {
        digest.update(name.as_bytes());
        let stamp = dir.and_then(|dir| std::fs::metadata(dir.join(&name)).ok());
        if let Some(meta) = stamp {
            digest.update(meta.len().to_le_bytes());
            let mtime = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            digest.update(mtime.to_le_bytes());
        }
    }
    digest.finalize().into()
}

/// A copy of a plugin library that imports the libraries this engine has.
pub struct CompatCopy {
    /// The copy, to load in place of the original.
    pub path: std::path::PathBuf,
    /// What was written there: the original with its imports renamed. A
    /// loader compares the file with it before loading.
    pub bytes: Vec<u8>,
    pub renames: Vec<Rename>,
}

/// On Windows, a copy of the plugin at `path`, whose contents are `bytes`, with its imports of
/// hash-named libraries the engine does not have renamed to the ones it does (kept under the user's
/// cache, one folder per original), or `None` when the plugin needs none, or on another platform.
/// The file at `path` is not read: the copy is of the bytes the caller checked.
#[cfg(target_os = "windows")]
pub fn compat_copy(path: &Path, bytes: &[u8], cache_dir: &Path) -> Option<CompatCopy> {
    use sha2::{Digest, Sha256};
    let (patched, renames) = rename_hashed_imports(bytes, &host_imports())?;
    let original_sha256: [u8; 32] = Sha256::digest(bytes).into();
    // One folder per original, per set of names and per state of the engine's libraries, so a changed
    // plugin, a rebuilt engine or a rebuilt shared library never meets a stale copy.
    let mut key = Sha256::new();
    key.update(original_sha256);
    for rename in &renames {
        key.update(rename.to.as_bytes());
    }
    key.update(host_fingerprint());
    let folder: String = key
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = cache_dir.join(folder);
    let target = dir.join(path.file_name()?);
    let fresh = std::fs::read(&target)
        .map(|have| have == patched)
        .unwrap_or(false);
    if !fresh {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&target, &patched).ok()?;
    }
    Some(CompatCopy {
        path: target,
        bytes: patched,
        renames,
    })
}

#[cfg(not(target_os = "windows"))]
pub fn compat_copy(_path: &Path, _bytes: &[u8], _cache_dir: &Path) -> Option<CompatCopy> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_test_binary_imports_kernel32() {
        let bytes = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        if cfg!(windows) {
            let imports = imported_libraries(&bytes).expect("a PE image");
            assert!(imports
                .iter()
                .any(|n| n.eq_ignore_ascii_case("kernel32.dll")));
        } else {
            assert!(imported_libraries(&bytes).is_none());
        }
    }
}

#[cfg(test)]
mod renamer_tests {
    use super::*;

    #[test]
    fn a_hashed_name_has_a_stem() {
        assert_eq!(
            hashed_stem("scenedb_api-286559dd0edfd722.dll"),
            Some("scenedb_api")
        );
        assert_eq!(hashed_stem("helio_dylib.dll"), None);
        assert_eq!(hashed_stem("a-b-0123456789abcdef.dll"), Some("a-b"));
        assert_eq!(hashed_stem("x-0123456789abcdeg.dll"), None);
    }

    #[test]
    fn an_old_hashed_import_meets_the_stable_name() {
        assert_eq!(library_stem("scenedb_api.dll"), Some("scenedb_api"));
        assert_eq!(
            library_stem("scenedb_api-286559dd0edfd722.dll"),
            Some("scenedb_api")
        );
        assert_ne!(library_stem("helio_dylib.dll"), Some("scenedb_api"));
    }
}

#[cfg(test)]
mod symbol_tests {
    use super::*;
    use pulsar_library_image::testing::fake_pe;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pulsar_imports_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_symbol_the_installed_library_no_longer_exports_is_named() {
        let dir = scratch("missing");
        std::fs::write(dir.join("helio_dylib.dll"), fake_pe(&["alpha"], &[])).unwrap();
        let plugin = fake_pe(
            &[],
            &[
                ("helio_dylib.dll", &["alpha", "beta", "gamma"]),
                ("gone_dylib.dll", &["x"]),
            ],
        );
        let (absent, stale) = diagnose(&plugin, &[dir.clone()]);
        assert_eq!(absent, ["gone_dylib.dll"]);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].total, 2);
        assert_eq!(stale[0].first, ["beta", "gamma"]);
        let text = explain_with(
            Path::new("plugins/editor/sky_editor.dll"),
            Path::new("plugins/editor/sky_editor.dll"),
            "LoadLibraryExW failed",
            &absent,
            &stale,
        );
        assert!(
            text.contains("sky_editor.dll imports symbol beta from helio_dylib.dll which that library no longer exports"),
            "{text}"
        );
        assert!(text.contains("gone_dylib.dll"), "{text}");
        assert!(text.contains("plugin_builder"), "{text}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_renamed_copy_is_named_in_the_message() {
        let text = explain_with(
            Path::new("a/p.dll"),
            Path::new("cache/ab/p.dll"),
            "failed",
            &[],
            &[],
        );
        assert!(text.contains("renamed copy"), "{text}");
    }

    #[test]
    fn the_cache_key_follows_the_shared_libraries() {
        let dir = scratch("fingerprint");
        let names = vec!["helio_dylib.dll".to_string()];
        std::fs::write(dir.join("helio_dylib.dll"), b"one").unwrap();
        let first = libraries_fingerprint(Some(&dir), &names);
        assert_eq!(first, libraries_fingerprint(Some(&dir), &names));
        std::fs::write(dir.join("helio_dylib.dll"), b"longer than one").unwrap();
        assert_ne!(
            first,
            libraries_fingerprint(Some(&dir), &names),
            "size changed"
        );
        let other = vec!["helio_dylib.dll".to_string(), "ui_dylib.dll".to_string()];
        assert_ne!(
            libraries_fingerprint(Some(&dir), &names),
            libraries_fingerprint(Some(&dir), &other),
            "the set changed"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod installed_check {
    use super::*;

    /// Every plugin library in `PULSAR_PLUGIN_DIR` resolves its imports, by file and by symbol,
    /// against the shared libraries in `PULSAR_ENGINE_DIR` (the folder of the engine executable):
    /// what the OS loader checks before a plugin's code runs. `cargo test -p plugin_manager --lib
    /// installed_plugins_resolve_their_imports -- --ignored` after `just plugins`.
    #[test]
    #[ignore = "reads an installed engine and plugins: set PULSAR_PLUGIN_DIR and PULSAR_ENGINE_DIR"]
    fn installed_plugins_resolve_their_imports() {
        let (Some(plugins), Some(engine)) = (
            std::env::var_os("PULSAR_PLUGIN_DIR"),
            std::env::var_os("PULSAR_ENGINE_DIR"),
        ) else {
            panic!("set PULSAR_PLUGIN_DIR and PULSAR_ENGINE_DIR");
        };
        let places = vec![
            std::path::PathBuf::from(&plugins),
            std::path::PathBuf::from(&engine),
        ];
        let (mut checked, mut broken) = (0, Vec::new());
        for entry in std::fs::read_dir(&plugins).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "dll") {
                continue;
            }
            checked += 1;
            let bytes = std::fs::read(&path).unwrap();
            let (absent, stale) = diagnose(&bytes, &places);
            if !absent.is_empty() || !stale.is_empty() {
                broken.push(explain_with(&path, &path, "check", &absent, &stale));
            }
        }
        println!("{checked} plugin libraries checked");
        assert!(
            broken.is_empty(),
            "{} of {checked} do not resolve:\n{}",
            broken.len(),
            broken.join("\n")
        );
    }
}
