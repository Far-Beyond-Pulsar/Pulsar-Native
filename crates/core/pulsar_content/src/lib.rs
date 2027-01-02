//! Shipped game content.
//!
//! A packaged game is an executable next to a `Content/` directory:
//!
//! ```text
//! MyGame/
//!   my_game_game(.exe)
//!   Content/
//!     game.toc, game_NNNN.pak  everything below, as a pak set: compressed,
//!                              encrypted, in containers of bounded size
//!     (or, with `--loose`, the same files as a directory tree:)
//!     Pulsar/project.json      runtime project settings (startup level, window, script limits)
//!     Pulsar/scripting.json    global scripts
//!     Pulsar/class_index.json  class GUID -> class directory
//!     Pulsar/asset_registry.json
//!     Pulsar/modules/<class id>.pvm  compiled class modules (`pulsar_class::modules`)
//!     src/classes/<Class>/{class.json, prefab.json}
//!     scenes/*.level           cooked levels (content-relative asset paths)
//!     assets/...               meshes, textures, materials
//! ```
//!
//! Paths inside content are **content-relative** and use `/`: the same
//! relative layout as the project, so a dev build reading loose files from
//! the project root and a packaged build reading its pak set resolve the
//! same names.
//!
//! | Module | What |
//! |--------|------|
//! | [`asset_ids`] | [`AssetIdReader`]: how a plugin's files say their own id, for the file index and the cook; [`ScriptNamedFiles`]: files a script may name by file name |
//! | [`references`](mod@references) | which files of a project name which, for the editor's References view |
//! | [`moved`] | [`MovedReferences`]: what names a file that is renamed or moved gets its new path |
//! | [`path_files`] | [`PathFileReader`]: which of a plugin's files are named by path, for the cook |
//! | [`bundle`] | content carried inside an app package, unpacked on first start |
//! | [`pak`] | the pak set format: [`write_pak_set`], [`PakSet`], [`ContentKey`] |
//! | [`root`] | [`ContentRoot`]: where content comes from, found at startup ([`ContentRoot::discover`]) |
//! | [`packer`] | [`ContentPacker`]: the host's cook-and-pack, for the editor's build |
//! | [`provider`] | [`ContentFsProvider`]: serves a pak through `engine_fs::virtual_fs`, so path-based loaders read it |
//! | [`settings`] | [`ProjectSettings`]: `Pulsar/project.json` |
//! | [`registry`] | [`AssetRegistry`]: `Pulsar/asset_registry.json` |

#![cfg_attr(test, expect(clippy::disallowed_methods))]
#![cfg_attr(not(test), warn(clippy::unwrap_used))]

pub mod asset_ids;
pub mod bundle;
pub mod device_log;
pub mod moved;
pub mod packer;
pub mod pak;
pub mod path_files;
pub mod provider;
pub mod references;
pub mod registry;
pub mod root;
pub mod settings;

pub use asset_ids::{
    index_asset_ids, AssetIdReader, AssetReferenceReader, FileAssetId, ScriptNamedFiles,
};
pub use moved::{MovedReferences, Updated};
pub use packer::{packer, ContentPacker, PackJob};
pub use pak::{
    compress_blocks, install_content_key, installed_content_key, write_pak_set, write_pak_set_from,
    ContentKey, ContentKeyError, PackEvent, PackReport, PackSettings, PackedBlock, PakEntry,
    PakError, PakInput, PakSet, CONTENT_KEY_FILE, PAK_VERSION, TOC_FILE_NAME,
};
pub use path_files::PathFileReader;
pub use provider::ContentFsProvider;
pub use references::{needed, read_references_ahead, references, Needed, References};
pub use registry::{AssetKind, AssetRecord, AssetRegistry, ASSET_REGISTRY_FILE};
pub use root::{
    current, is_shipped, set_current, ContentRoot, RootError, CONTENT_DIR_ENV, CONTENT_DIR_NAME,
    EDITOR_RUN_ENV, PROJECT_ROOT_ENV,
};
/// Where a game holds what the project says of single textures, content-relative
/// (`helio_textures::texture_groups::OVERRIDES_FILE`, whose crate this one does
/// not know).
pub const TEXTURE_OVERRIDES_FILE: &str = ".pulsar/texture_groups.json";

pub use settings::{
    default_level, edit_project_file, read_project_file, BuildProfile, PresentModeSetting,
    ProjectSettings, ScriptProfileLimits, ScriptSettings, SimulationSettings, StartupChoice,
    WindowSettings, DEFAULT_LEVELS, ENGINE_SETTINGS_DIR, PROJECT_SETTINGS_FILE,
};

/// Class GUID -> class directory index a packaged game reads instead of
/// scanning `src/classes` (written by the packager).
pub const CLASS_INDEX_FILE: &str = "Pulsar/class_index.json";

/// Normalize a content-relative path: `/` separators, no leading `./` or
/// `/`, no empty or `.` components. `None` for paths that leave the content
/// root (`..`) or are absolute on Windows (`C:`).
pub fn normalize_rel(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            p if p.contains(':') => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::normalize_rel;

    #[test]
    fn relative_paths_normalize() {
        assert_eq!(
            normalize_rel("./a\\b//c.mesh").as_deref(),
            Some("a/b/c.mesh")
        );
        assert_eq!(
            normalize_rel("/Pulsar/project.json").as_deref(),
            Some("Pulsar/project.json")
        );
        assert_eq!(normalize_rel("../x"), None);
        assert_eq!(normalize_rel("C:/x"), None);
        assert_eq!(normalize_rel(""), None);
    }
}
