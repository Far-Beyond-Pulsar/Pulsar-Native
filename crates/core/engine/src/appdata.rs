//! App data and resource directory management for Pulsar Engine
//
// This module handles creation and management of app data directories, themes, and config files.

use crate::settings::EngineSettings;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Themes shipped with the engine, embedded into the binary at compile time.
///
/// Embedding (rather than reading a source-tree path) is what lets the engine seed
/// and update its own theme cache on *any* machine, not just a dev checkout.
// In a debug build RustEmbed's generated code reads the engine's own
// `themes/` folder from disk: the engine's install, not a project.
#[expect(clippy::disallowed_methods)]
mod bundled_themes {
    use rust_embed::RustEmbed;

    #[derive(RustEmbed)]
    #[folder = "$CARGO_MANIFEST_DIR/../../../themes"]
    #[include = "*.json"]
    pub(super) struct BundledThemes;
}
use bundled_themes::BundledThemes;

pub struct AppDataPaths {
    pub appdata_dir: PathBuf,
    pub themes_dir: PathBuf,
    pub config_dir: PathBuf,
    pub config_file: PathBuf,
}

// std::fs allowed: the engine's own per-user app data and config dir, outside any project
#[expect(clippy::disallowed_methods)]
/// Set up app data directories and copy bundled resources if needed.
pub fn setup_appdata() -> AppDataPaths {
    // The layout the Hub installs into (`pulsar_install_layout`).
    let appdata_dir = pulsar_install_layout::appdata_dir();
    let themes_dir = pulsar_install_layout::themes_dir();
    let config_dir = appdata_dir.join("configs");
    let config_file = config_dir.join("engine.toml");

    // Sync the engine's bundled themes into the user's theme cache, updating our own
    // themes while leaving anything the user added or edited untouched.
    if let Err(e) = fs::create_dir_all(&themes_dir) {
        tracing::error!("Failed to create themes directory: {e}");
    } else {
        let manifest_path = appdata_dir.join(".themes_cache.json");
        sync_bundled_themes(&themes_dir, &manifest_path);
    }

    // Create default config if not present
    if !config_file.exists() {
        if let Err(e) = fs::create_dir_all(&config_dir) {
            tracing::error!("Failed to create config directory: {e}");
        }
        let default_settings = EngineSettings::default();
        default_settings.save(&config_file);
    }

    AppDataPaths {
        appdata_dir,
        themes_dir,
        config_dir,
        config_file,
    }
}

/// Stable, dependency-free content hash (FNV-1a, 64-bit) used to detect whether a
/// cached theme file still matches the version the engine last wrote.
fn content_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

// std::fs allowed: the engine's own per-user theme cache, outside any project
#[expect(clippy::disallowed_methods)]
/// Synchronise the engine's bundled themes into the user's theme cache.
///
/// A small manifest (`{filename -> hash the engine last wrote}`) is kept next to the
/// cache so we can tell engine-owned files apart from the user's. The rules:
///
/// - **New** bundled themes are written into the cache.
/// - Engine-owned themes the user has **not** edited are refreshed to the current
///   shipped version (this is the "update its own cache" behaviour).
/// - A cache file that no longer matches what we last shipped is treated as
///   **user-edited** and left completely untouched.
/// - Files the user **added themselves** (not part of the bundle) are never touched.
/// - Bundled themes **removed** in an engine update are deleted only if the user
///   never edited them; edited copies are preserved.
///
/// The manifest is stored in `appdata_dir` (not `themes_dir`) so the theme watcher,
/// which loads every `*.json` in `themes_dir`, never tries to parse it as a theme.
fn sync_bundled_themes(themes_dir: &Path, manifest_path: &Path) {
    // Manifest of what the engine last wrote: filename -> content hash.
    let manifest: HashMap<String, String> = fs::read_to_string(manifest_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let mut next_manifest: HashMap<String, String> = HashMap::new();
    let mut bundled_names: HashSet<String> = HashSet::new();

    for file in BundledThemes::iter() {
        let name = file.as_ref().to_string();
        // Only handle flat, top-level `*.json` theme files.
        if !name.ends_with(".json") || name.contains('/') || name.contains('\\') {
            continue;
        }
        let Some(embedded) = BundledThemes::get(&name) else {
            continue;
        };
        let new_bytes = embedded.data.as_ref();
        let new_hash = content_hash(new_bytes);
        bundled_names.insert(name.clone());

        let dest = themes_dir.join(&name);
        let prev_hash = manifest.get(&name).cloned();

        // Brand-new theme (or one a previous engine version had removed): seed it.
        if !dest.exists() {
            match fs::write(&dest, new_bytes) {
                Ok(_) => {
                    next_manifest.insert(name, new_hash);
                }
                Err(e) => tracing::error!("Failed to write bundled theme {name}: {e}"),
            }
            continue;
        }

        // Compare the cached file against what we last shipped.
        let disk_hash = match fs::read(&dest) {
            Ok(bytes) => content_hash(&bytes),
            Err(e) => {
                tracing::warn!("Failed to read cached theme {name}, refreshing it: {e}");
                let _ = fs::write(&dest, new_bytes);
                next_manifest.insert(name, new_hash);
                continue;
            }
        };

        // Engine-owned & untouched if it still matches our last write, or (for caches
        // that predate the manifest) if it's byte-identical to the current bundle.
        let engine_owned_unmodified = match &prev_hash {
            Some(prev) => *prev == disk_hash,
            None => disk_hash == new_hash,
        };

        if engine_owned_unmodified {
            if disk_hash != new_hash {
                if let Err(e) = fs::write(&dest, new_bytes) {
                    tracing::error!("Failed to update bundled theme {name}: {e}");
                }
            }
            next_manifest.insert(name, new_hash);
        } else {
            // User created or edited this file — never overwrite it. Keep remembering
            // our last shipped hash (if any) so future updates still detect the edit.
            if let Some(prev) = prev_hash {
                next_manifest.insert(name, prev);
            }
        }
    }

    // Clean up engine themes that are no longer bundled, but only when the user never
    // edited them (i.e. the cache still matches the hash we last wrote).
    for (name, prev_hash) in manifest.iter() {
        if bundled_names.contains(name) {
            continue;
        }
        let dest = themes_dir.join(name);
        match fs::read(&dest) {
            Ok(bytes) if content_hash(&bytes) == *prev_hash => {
                if let Err(e) = fs::remove_file(&dest) {
                    tracing::warn!("Failed to remove retired theme {name}: {e}");
                }
            }
            // Edited by the user, or already gone — leave it and stop tracking it.
            _ => {}
        }
    }

    // Persist the refreshed manifest.
    match serde_json::to_string_pretty(&next_manifest) {
        Ok(json) => {
            if let Err(e) = fs::write(manifest_path, json) {
                tracing::error!("Failed to write theme cache manifest: {e}");
            }
        }
        Err(e) => tracing::error!("Failed to serialize theme cache manifest: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::BundledThemes;

    fn parse(file: &str) -> ui::ThemeSet {
        let data = BundledThemes::get(file).expect("bundled theme exists");
        serde_json::from_slice(&data.data).unwrap_or_else(|error| panic!("{file}: {error}"))
    }

    /// An invalid theme file is only logged and skipped at runtime ("ignored
    /// invalid theme file"), and the first theme with a name wins, so a typo
    /// would make a theme silently vanish from the theme dropdown.
    #[test]
    fn every_bundled_theme_parses_and_names_are_unique() {
        let mut names = std::collections::HashMap::new();
        for file in BundledThemes::iter() {
            let set = parse(&file);
            assert!(!set.themes.is_empty(), "{file} defines no themes");
            for theme in set.themes {
                if let Some(first) = names.insert(theme.name.to_string(), file.to_string()) {
                    panic!(
                        "theme {:?} is defined in both {first} and {file}",
                        theme.name
                    );
                }
            }
        }
        assert!(!names.is_empty(), "no themes are bundled");
    }

    /// A name that no code reads is skipped, and the editor then shows its own
    /// colour instead of the one in the file.
    #[test]
    fn every_name_in_a_bundled_theme_is_read() {
        let mut unknown = Vec::new();
        for file in BundledThemes::iter() {
            let data = BundledThemes::get(&file).expect("bundled theme exists");
            let theme = serde_json::from_slice(&data.data).unwrap();
            let names = ui::ThemeSet::unknown_names(&theme);
            unknown.extend(names.iter().map(|name| format!("{file}: {name}")));
        }
        assert!(unknown.is_empty(), "{unknown:#?}");
    }

    /// The themes name this file as their schema, so that a text editor shows a
    /// wrong name while it is typed. Run with `UPDATE_THEME_SCHEMA=1` to write
    /// it again after a change to the theme types.
    #[test]
    fn the_schema_file_describes_the_theme_types() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../.theme-schema.json");
        let mut schema = serde_json::to_string_pretty(ui::ThemeSet::json_schema()).unwrap();
        schema.push('\n');
        if std::env::var_os("UPDATE_THEME_SCHEMA").is_some() {
            engine_fs::virtual_fs::save_file(path.as_ref(), schema.as_bytes()).unwrap();
        }
        let file = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        assert!(file == schema, "run this test with UPDATE_THEME_SCHEMA=1");
    }

    #[test]
    fn the_night_owl_family_is_bundled_with_syntax_colors() {
        let set = parse("night-owl.json");
        let themes: Vec<_> = set.themes.iter().map(|t| t.name.to_string()).collect();
        assert_eq!(themes, ["Night Owl", "Night Owl Light"]);
        assert!(set.themes.iter().any(|t| t.mode.is_dark()));
        assert!(set.themes.iter().any(|t| !t.mode.is_dark()));
        for theme in &set.themes {
            assert!(
                theme.highlight.is_some(),
                "{} has no syntax colors",
                theme.name
            );
        }
    }
}
