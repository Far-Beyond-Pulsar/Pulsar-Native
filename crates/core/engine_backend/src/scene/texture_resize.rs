//! Textures that must load again because their size changed.
//!
//! A texture's size is part of its cook. When the groups that claim a texture
//! now ask for another size than the one it was loaded at (a second component
//! claimed a larger group, a claim was released, the preset or the overrides
//! file changed), `helio_component` reports the source
//! ([`helio_textures::texture_groups::StaleCursor`]). This is the host half:
//! each world reads its own cursor and calls `World::asset_source_changed` for
//! the sources it shows, so the world loads them again (off the frame thread,
//! under the frame's asset budget) and rebinds every component showing them.
//!
//! Nothing here runs when nothing changed: the frame's check is the scene's
//! entry in a small table and one atomic load.

use std::sync::{Arc, Mutex, Weak};

use helio_textures::texture_groups::StaleCursor;
use parking_lot::RwLock;
use pulsar_scenedb::SceneDb;

use super::SharedScene;

/// The most sources one call hands to the world, however large the budget:
/// every one is a hash lookup and a queued load, and the rest wait for the
/// next frame.
const MAX_PER_CALL: usize = 1024;

/// One cursor per scene still alive, found by the scene's address.
fn cursors() -> &'static Mutex<Vec<(Weak<RwLock<SceneDb>>, StaleCursor)>> {
    // Static: the pump is a free function of the shared scene, which has no
    // field of its own for this.
    static CURSORS: std::sync::OnceLock<Mutex<Vec<(Weak<RwLock<SceneDb>>, StaleCursor)>>> =
        std::sync::OnceLock::new();
    CURSORS.get_or_init(Default::default)
}

/// Run `f` on `scene`'s cursor, registering one the first time (it starts at
/// the sizes in force now) and forgetting the cursors of scenes that are gone.
fn with_cursor<R>(scene: &SharedScene, f: impl FnOnce(&StaleCursor) -> R) -> R {
    let mut table = cursors().lock().unwrap_or_else(|p| p.into_inner());
    let me = Arc::downgrade(scene);
    if let Some((_, cursor)) = table.iter().find(|(known, _)| Weak::ptr_eq(known, &me)) {
        return f(cursor);
    }
    table.retain(|(known, _)| known.strong_count() > 0);
    table.push((me, StaleCursor::new()));
    f(&table.last().expect("pushed").1)
}

/// Every scene with a cursor that is still alive.
pub(super) fn scenes() -> Vec<SharedScene> {
    let table = cursors().lock().unwrap_or_else(|p| p.into_inner());
    table
        .iter()
        .filter_map(|(scene, _)| scene.upgrade())
        .collect()
}

/// Whether some texture `scene` shows was loaded at a size its groups no
/// longer ask for and the scene has not been told yet.
pub fn pending(scene: &SharedScene) -> bool {
    with_cursor(scene, StaleCursor::has_unread)
}

/// Queue the reload of the next sources whose size changed (at most `limit`,
/// the rest on a later call) in `world`, which is `scene`'s. Returns how many
/// assets were queued.
pub fn reload(scene: &SharedScene, world: &mut pulsar_scenedb::World, limit: usize) -> usize {
    let sources = with_cursor(scene, |cursor| cursor.read(limit.clamp(1, MAX_PER_CALL)));
    sources
        .iter()
        .map(|source| world.asset_source_changed(source))
        .sum()
}
