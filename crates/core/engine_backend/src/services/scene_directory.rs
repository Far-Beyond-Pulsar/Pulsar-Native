//! The live scenes a tool may look at (the SceneDB Inspector).
//!
//! Whoever owns a [`SharedScene`] [publishes](publish) it and keeps the
//! returned [`PublishedScene`] for as long as the scene should be listed.
//! The directory holds only weak handles: it owns no scene, copies nothing
//! and never locks one. A tool reads the scene through the handle itself,
//! under the scene's own lock.
//!
//! There is one directory for the editor and its plugin libraries
//! ([`EngineContext::shared`]).

use std::sync::{Arc, Weak};

use engine_state::{EngineContext, ResourceHandle};

use crate::scene::SharedScene;

type SceneLock = parking_lot::RwLock<pulsar_scenedb::SceneDb>;

/// Names a scene at the time it is listed (its level may change).
pub type SceneLabel = Box<dyn Fn() -> String + Send + Sync>;

struct Entry {
    id: u64,
    label: Arc<dyn Fn() -> String + Send + Sync>,
    scene: Weak<SceneLock>,
}

#[derive(Default)]
struct Directory {
    entries: Vec<Entry>,
    /// The id given last.
    last: u64,
}

fn directory() -> ResourceHandle<Directory> {
    EngineContext::shared()
}

/// A scene's entry in the directory; dropping it removes it.
#[must_use = "the scene is listed only while this is kept"]
#[derive(Debug)]
pub struct PublishedScene(u64);

impl Drop for PublishedScene {
    fn drop(&mut self) {
        let own = self.0;
        directory().update(|directory| directory.entries.retain(|entry| entry.id != own));
    }
}

/// List `scene` under what `label` returns.
pub fn publish(scene: &SharedScene, label: SceneLabel) -> PublishedScene {
    let label = label.into();
    let scene = Arc::downgrade(scene);
    directory().update(|directory| {
        directory.last += 1;
        let id = directory.last;
        directory.entries.push(Entry { id, label, scene });
        PublishedScene(id)
    })
}

/// A listed scene, alive while this is held.
#[derive(Clone)]
pub struct ListedScene {
    /// Stable while the publication is kept.
    pub id: u64,
    pub label: String,
    pub scene: SharedScene,
}

/// Every published scene that is still alive, oldest first.
pub fn list() -> Vec<ListedScene> {
    // The labels run outside the directory's lock: one may take its owner's
    // lock, and the owner may be publishing.
    #[expect(
        clippy::needless_collect,
        reason = "the directory's lock must end before the labels run"
    )]
    let live: Vec<_> = directory()
        .read()
        .entries
        .iter()
        .filter_map(|entry| Some((entry.id, entry.label.clone(), entry.scene.upgrade()?)))
        .collect();
    live.into_iter()
        .map(|(id, label, scene)| ListedScene {
            id,
            label: label(),
            scene,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_is_listed_while_published_and_alive() {
        let scene: SharedScene = Arc::new(parking_lot::RwLock::new(crate::scene::new_scene()));
        let published = publish(&scene, Box::new(|| "listed-test".to_string()));
        let find = || list().into_iter().any(|s| s.label == "listed-test");
        assert!(find());
        drop(published);
        assert!(!find());

        let published = publish(&scene, Box::new(|| "listed-test".to_string()));
        drop(scene);
        assert!(!find(), "a dropped scene is not listed or kept alive");
        drop(published);
    }
}
