//! The folders of a level in which things of several zones may be.

use std::collections::HashSet;

use engine_backend::scene::SceneWorldExt;
use pulsar_scenedb::{Entity, World};

/// The folders of a level with something in them that one zone alone has, by
/// their ids. A folder has no component, is no space of its own (a rigid frame or
/// a content space), and is under nothing but folders.
///
/// The object of a frame with zones of its own ([`super::map`]) counts as one,
/// whatever it is made of: a planet is in every zone, and what is on it is in one.
///
/// Every zone has all of them for as long as the level is played, for what is
/// in them may come from another zone. A thing goes from zone to zone out of
/// its folder and into the same one there, and the scenery beside it stays.
///
/// **Limit.** A folder that a script moves, hides or destroys is so in that
/// script's zone only. What stands in it keeps its place in the world when it
/// goes to another zone, and is under nothing there if the folder is gone. What
/// is a player's goes with its place in the folder, and is misplaced in a zone
/// where that stands elsewhere or is gone.
#[derive(Clone, Debug, Default)]
pub(crate) struct Folders(HashSet<String>);

impl Folders {
    /// `false`: the folder `id` was known already.
    pub fn insert(&mut self, id: &str) -> bool {
        self.0.insert(id.to_owned())
    }

    pub fn ids(&self) -> impl Iterator<Item = &String> {
        self.0.iter()
    }

    /// Whether `object` is one of them.
    pub fn has(&self, world: &World, object: Entity) -> bool {
        let id = world.stable_id_of(object);
        id.is_some_and(|id| self.0.contains(id))
    }

    /// The object that `object` goes from zone to zone with: the topmost one it
    /// is under that is not one of these folders, or itself.
    pub fn top_of(&self, world: &World, object: Entity) -> Entity {
        let parent = |object: &Entity| {
            let parent = world.parent_of(*object);
            parent.filter(|parent| !self.has(world, *parent))
        };
        let above = std::iter::successors(Some(object), parent);
        above.last().unwrap_or(object)
    }
}
