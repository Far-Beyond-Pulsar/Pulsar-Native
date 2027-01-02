//! The Pulsar filesystem library: every file the engine, the editor and the
//! plugins read or write goes through it.
//!
//! - [`virtual_fs`]: the free functions everything calls (`read_file`,
//!   `write_file`, `open_read`, `manifest`, ...), routed to the active
//!   [`FsProvider`] (local disk, a remote `pulsar-studio` project, a
//!   peer-to-peer session) with the plugin folders composed over it
//!   ([`virtual_fs::mounts`]: `plugins/<owner>/` in every project for each
//!   plugin that provides files, and the engine's `plugins/pulsar/`; only
//!   their owner changes them).
//! - [`providers`]: the provider trait and its implementations.
//! - [`project_path`]: whether a path that a caller names is in the project.
//! - [`events`]: change notifications for what the editor wrote.
//! - [`format_version`]: refusing files a newer engine wrote.
//! - [`file_index`]: the persistent, disposable SQLite index of a local
//!   project's files and stable asset ids, and [`watchers`], which keeps it
//!   current and publishes the asset updates plugins ask for.
//! - [`sync`]: the file sync of project-wide editing sessions, and its edit
//!   gate.
//! - [`sync_plan`]: what joining a session does to each differing file.
//! - [`sync_status`]: where each file stands in a shared session.
//! - [`import_options`]: per-asset import settings.
//! - [`editor_lock`]: notices a second editor process on one project.
//! - [`asset_lookup`] and [`read_ahead`]: what a level's components ask about
//!   their assets, kept and asked ahead on a worker.
//!
//! `std::fs` is a disallowed method across the workspace (the root
//! `clippy.toml`); only the providers here, build scripts and tests touch the
//! disk directly (`architecture/std-fs-allowed.txt`, shrink-only).
//!
//! Traits and gameplay roles are `pulsar_traits`', not this crate's.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

pub mod asset_lookup;
pub mod crash_reports;
pub mod disk_budget;
pub mod edit_journal;
pub mod editor_lock;
pub mod events;
#[cfg_attr(target_arch = "wasm32", path = "file_index_web.rs")]
pub mod file_index;
pub mod format_version;
pub mod import_options;
mod level_folders;
pub mod picker;
pub mod private_paths;
pub mod project_path;
pub mod project_temp;
pub mod providers;
pub mod read_ahead;
pub mod sync;
pub mod sync_plan;
pub mod sync_status;
pub mod virtual_fs;
pub mod watchers;

pub use asset_lookup::{asset_file_for_id, asset_path_for_id};
pub use file_index::{
    asset_id_manifest, asset_link_generation, first_unresolved, move_open_project_file_indexes,
    normalize_absolute_path, open_project_file_index, project_file_index_for_path,
    update_open_project_file_indexes, AssetDep, AssetDependent, FileIndexQuery, FileIndexSort,
    FileTypeClassifier, IndexedFile, ProjectFileIndex, ASSET_ID_MANIFEST,
};
pub use level_folders::is_objects_folder;
#[cfg(target_arch = "wasm32")]
pub use providers::fetch_over_http;
#[cfg(feature = "p2p")]
pub use providers::P2pFsProvider;
pub use providers::{
    is_unindexed_dir, FsAccess, FsEntry, FsMetadata, FsProvider, FsWriter, LocalFsProvider,
    ManifestEntry, PackagedFsProvider, ReadSeek, PACKAGED_INDEX_FILE, UNINDEXED_DIRS,
};
#[cfg(feature = "remote")]
pub use providers::{RemoteConfig, RemoteFsProvider};
pub use virtual_fs::{
    cloud_join, is_cloud_path, CacheFolder, EmbeddedFile, FileProvider, FolderSource, InGame,
    MemoryFolder, PluginFolder, ReadOnlyMount,
};
pub use watchers::AssetChangeKind;

pub use events::{emit, subscribe, FsChangeKind, FsEvent};
