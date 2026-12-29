//! What a frame is called on every machine, in every run and in saves.

use std::collections::HashMap;
use std::sync::Mutex;

pub use pulsar_scenedb::stream::FrameKey;
use pulsar_scenedb::{Entity, World};

use super::{marks_frame, FrameError, RigidFrame};
use crate::components::{Name, StableId};
use crate::id_index::Ids;
use crate::journal_follower::{Behind, JournalFollower};

/// The level itself: what is in no other frame is in this one.
pub const LEVEL_FRAME: FrameKey = FrameKey(0);

/// A key is written as its number: `#[serde(with = "key_as_number")]`.
pub(super) mod key_as_number {
    use serde::{Deserialize as _, Deserializer, Serializer};

    use super::FrameKey;

    pub fn serialize<S: Serializer>(key: &FrameKey, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_u64(key.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<FrameKey, D::Error> {
        u64::deserialize(from).map(FrameKey)
    }
}

/// The key of the frame whose object has the id `stable_id`. The one place it
/// is worked out: streaming, physics and the network have to agree on it.
pub fn frame_key(stable_id: &str) -> FrameKey {
    // `LEVEL_FRAME` is taken.
    FrameKey(same_everywhere(stable_id.bytes()).max(1))
}

/// A hash of `bytes` that every machine and version gives them (FNV-1a).
pub(crate) fn same_everywhere(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The key of the frame that `owner` is; `None` when it is none.
pub fn frame_key_of(world: &World, owner: Entity) -> Option<FrameKey> {
    world.get::<RigidFrame>(owner)?;
    let id = world.get::<StableId>(owner)?;
    Some(frame_key(id.as_str()))
}

/// The frames of a world by key, kept as [`crate::id_index`] keeps ids.
#[derive(Default)]
struct FrameIndex(Mutex<(JournalFollower, Ids<FrameKey>)>);

/// The object that is the frame `key`. `None` for [`LEVEL_FRAME`], which no
/// object is.
pub fn frame_of(world: &World, key: FrameKey) -> Option<Entity> {
    if key == LEVEL_FRAME {
        return None;
    }
    let index = world.extension::<FrameIndex>();
    let mut state = index.0.lock().unwrap_or_else(|poison| poison.into_inner());
    let (follower, ids) = &mut *state;
    follower.catch_up(
        world,
        |world| {
            vec![
                world.open_change_cursor::<RigidFrame>(),
                world.open_change_cursor::<StableId>(),
            ]
        },
        |behind| match behind {
            Behind::Entities(entities) => {
                for entity in entities {
                    match frame_key_of(world, entity) {
                        Some(key) => ids.remember(entity, &key),
                        None => ids.forget(entity),
                    }
                }
            }
            Behind::Everything => {
                *ids = Ids::default();
                for (entity, _) in world.query::<&RigidFrame>() {
                    if let Some(key) = frame_key_of(world, entity) {
                        ids.remember(entity, &key);
                    }
                }
            }
        },
    );
    ids.first(&key)
}

/// The frames of a level that is being checked, before any of it is in a
/// world. Two with one key would be one frame to everything that names frames.
#[derive(Default)]
pub struct FramesRead(HashMap<FrameKey, String>);

impl FramesRead {
    /// Look at the next object of the level, which will go into `world`. Fails
    /// when it is a frame whose key another one has already.
    pub fn add(
        &mut self,
        world: &World,
        id: &str,
        name: &str,
        props: &HashMap<String, serde_json::Value>,
    ) -> Result<(), FrameError> {
        if !marks_frame(props) {
            return Ok(());
        }
        let key = frame_key(id);
        let second = called_by(name, id);
        let there = frame_of(world, key).map(|owner| called(world, owner));
        match there.or_else(|| self.0.insert(key, second.clone())) {
            Some(first) => Err(FrameError::SameKey { first, second }),
            None => Ok(()),
        }
    }
}

/// What a message calls `object`.
pub(super) fn called(world: &World, object: Entity) -> String {
    let name = world.get::<Name>(object).map_or("", |name| name.0.as_str());
    let id = world.get::<StableId>(object).map_or("", StableId::as_str);
    called_by(name, id)
}

fn called_by(name: &str, id: &str) -> String {
    format!("'{name}' (id '{id}')")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::{clear_frame, make_frame, FRAME_PROP};
    use crate::world_ext::{SceneWorldExt, SpawnObject};

    /// Two ids with one FNV-1a hash.
    const SAME: [&str; 2] = ["8yn0iYCKYHlIj4-BwPqk", "GReLUrM4wMqfg9yzV3KQ"];

    fn object(world: &mut World, id: &str, name: &str) -> Entity {
        world
            .spawn_object(SpawnObject::new(name).with_id(id))
            .unwrap()
    }

    fn marked(rigid: bool) -> HashMap<String, serde_json::Value> {
        HashMap::from([(FRAME_PROP.to_string(), serde_json::Value::Bool(rigid))])
    }

    #[test]
    fn a_key_never_changes() {
        // Other machines and saved games know it.
        assert_eq!(frame_key(SAME[0]), FrameKey(0x4eac_0c95_5408_67e4));
        assert_ne!(frame_key(""), LEVEL_FRAME);
    }

    #[test]
    fn a_frame_is_found_by_its_key_while_it_is_one() {
        let mut world = World::new();
        let earth = object(&mut world, "earth", "Earth");
        let key = frame_key("earth");
        assert_eq!(frame_of(&world, key), None, "an ordinary object");
        make_frame(&mut world, earth).unwrap();
        assert_eq!(frame_of(&world, key), Some(earth));
        assert_eq!(frame_key_of(&world, earth), Some(key));
        clear_frame(&mut world, earth);
        assert_eq!(frame_of(&world, key), None);
        make_frame(&mut world, earth).unwrap();
        world.despawn_tree(earth);
        assert_eq!(frame_of(&world, key), None);
        assert_eq!(frame_of(&world, LEVEL_FRAME), None);
    }

    #[test]
    fn two_frames_with_one_key_are_refused_by_name() {
        let mut world = World::new();
        let mut read = FramesRead::default();
        let refused = |result: Result<(), FrameError>| {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("Earth") && error.contains("Mars"), "{error}");
        };
        read.add(&world, SAME[0], "Earth", &marked(true)).unwrap();
        // Only a frame has a key.
        read.add(&world, SAME[1], "Mars", &marked(false)).unwrap();
        refused(read.add(&world, SAME[1], "Mars", &marked(true)));

        // One is in the world already.
        let earth = object(&mut world, SAME[0], "Earth");
        make_frame(&mut world, earth).unwrap();
        refused(FramesRead::default().add(&world, SAME[1], "Mars", &marked(true)));
    }
}
