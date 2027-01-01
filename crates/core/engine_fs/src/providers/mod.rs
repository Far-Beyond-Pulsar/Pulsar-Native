//! Filesystem provider abstraction and implementations
//!
//! This module contains the core [`FsProvider`] trait and concrete implementations
//! for both local disk and remote (HTTP-based) filesystems.

pub(crate) mod local;
#[cfg(feature = "p2p")]
pub mod p2p;
mod packaged;
mod provider_trait;
#[cfg(feature = "remote")]
mod remote;

// Re-export all public types
#[cfg(unix)]
pub use local::device;
pub use local::{try_lock_file, LocalFsProvider};
#[cfg(feature = "p2p")]
pub use p2p::P2pFsProvider;
#[cfg(target_arch = "wasm32")]
pub use packaged::fetch_over_http;
pub use packaged::{PackagedFsProvider, PACKAGED_INDEX_FILE};
pub use provider_trait::{is_unindexed, is_unindexed_dir, UNINDEXED_DIRS};
pub use provider_trait::{
    FsAccess, FsEntry, FsMetadata, FsProvider, FsWriter, ManifestEntry, ReadSeek,
};
#[cfg(feature = "remote")]
pub use remote::{RemoteConfig, RemoteFsProvider};
