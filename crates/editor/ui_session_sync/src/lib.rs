//! Joining a project-wide editing session when the local files differ from the
//! authority's: the plan of [`engine_fs::sync_plan`] shown for review, the
//! conflicts settled, and the sync run while editing stays blocked.
//!
//! The transfer itself is behind [`JoinBackend`]; [`FakeJoinBackend`] stands in
//! for it in tests and previews. See `docs/public/docs/engine-dev/multiplayer/project-sessions.md`,
//! section 4.1.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

mod components;
mod utils;

pub use components::diff_viewer::{DiffFileEntry, DiffViewer, PreparedDiff};
pub use components::read_only_banner::ReadOnlyBanner;
pub use components::window::{open_join_window, JoinWindow};
pub use components::{JoinEvent, JoinScreen, Phase};
pub use engine_fs::sync::SyncMode;
pub use utils::backend::{Applied, JoinBackend, SessionIdentity, SyncProgress};
pub use utils::fake::FakeJoinBackend;
pub use utils::model::{Count, JoinModel, Totals};
pub use utils::store_backend::StoreBackend;
pub use utils::summary::Summary;
