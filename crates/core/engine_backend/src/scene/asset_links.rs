//! Components whose asset links must be resolved again because the project's
//! file index changed what carries an asset id (`engine_fs::asset_link_generation`):
//! a rename, a removal, an asset indexed after the component that names it.
//!
//! A component resolves a link when the link itself is written and keeps the
//! result; this is the other half. Each plugin that does so submits an
//! [`AssetLinksChangedRegistration`](super::game_hooks::AssetLinksChangedRegistration).
//! When nothing changed the frame's check is one atomic load and the scene's
//! entry in a small table.

use std::sync::{Arc, Mutex, Weak};

use parking_lot::RwLock;
use pulsar_scenedb::SceneDb;

use super::SharedScene;

/// The link count each scene still alive last heard, found by its address.
type Heard = Vec<(Weak<RwLock<SceneDb>>, u64)>;

fn heard() -> &'static Mutex<Heard> {
    // Static, as `texture_resize`'s cursors: the pump is a free function of
    // the shared scene, which has no field of its own for this.
    static HEARD: std::sync::OnceLock<Mutex<Heard>> = std::sync::OnceLock::new();
    HEARD.get_or_init(Default::default)
}

/// Whether asset links changed since `scene` was last asked. A scene asked for
/// the first time hears every change made so far: its components may have
/// resolved before one.
pub fn take_change(scene: &SharedScene) -> bool {
    let now = engine_fs::asset_link_generation();
    let mut table = heard().lock().unwrap_or_else(|p| p.into_inner());
    let me = Arc::downgrade(scene);
    if let Some((_, seen)) = table.iter_mut().find(|(known, _)| Weak::ptr_eq(known, &me)) {
        return std::mem::replace(seen, now) != now;
    }
    table.retain(|(known, _)| known.strong_count() > 0);
    table.push((me, now));
    now != 0
}
