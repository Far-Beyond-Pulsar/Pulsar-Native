//! Where the frames are that replicated objects are relative to.
//!
//! An object's transform is relative to its parent, and players are sent it so.
//! How near a player is to it is measured in the world, so the grid is told
//! where each parent is that is not where the world is.

use std::collections::HashMap;

use pulsar_scene_model::frames::{frame_key, FrameKey, LEVEL_FRAME};
use pulsar_scene_model::hierarchy_transform::world_matrix_of;
use pulsar_scene_model::{Parent, StableId};
use pulsar_scenedb::cells::Anchor;
use pulsar_scenedb::{Entity, World};

/// What changed: where a frame is now, or that it is no more.
pub(super) type Moved = Vec<(FrameKey, Option<Anchor>)>;

#[derive(Default)]
pub(super) struct Anchors {
    /// What the grid was last told.
    told: HashMap<FrameKey, Anchor>,
    /// What this send found, by parent. `None`: it is where the world is.
    now: HashMap<Entity, Option<(FrameKey, Anchor)>>,
}

impl Anchors {
    /// The frame the transform of `entity` is relative to.
    pub fn frame_of(&mut self, world: &World, entity: Entity) -> FrameKey {
        let Some(parent) = world.get::<Parent>(entity).map(|parent| parent.0) else {
            return LEVEL_FRAME;
        };
        let found = self.now.entry(parent);
        // A folder that was never moved is no frame: its objects share the
        // world's segments.
        let found = found.or_insert_with(|| anchor_of(world, parent));
        found.map_or(LEVEL_FRAME, |(key, _)| key)
    }

    /// What changed since the last call, of the frames asked for since then.
    pub fn take_moved(&mut self) -> Moved {
        let now: HashMap<FrameKey, Anchor> = self.now.drain().filter_map(|(_, it)| it).collect();
        let gone = self.told.keys().filter(|key| !now.contains_key(key));
        let mut moved: Moved = gone.map(|key| (*key, None)).collect();
        let new = now
            .iter()
            .filter(|(key, at)| self.told.get(key) != Some(at));
        moved.extend(new.map(|(key, at)| (*key, Some(*at))));
        self.told = now;
        moved
    }
}

fn anchor_of(world: &World, parent: Entity) -> Option<(FrameKey, Anchor)> {
    let matrix = world_matrix_of(world, parent)?;
    let columns = matrix.to_cols_array_2d();
    let part = |column: usize| [columns[column][0], columns[column][1], columns[column][2]];
    let anchor = Anchor {
        origin: part(3),
        axes: [part(0), part(1), part(2)],
    };
    let still = Anchor {
        origin: [0.0; 3],
        axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };
    if anchor == still {
        return None;
    }
    let id = world.get::<StableId>(parent)?;
    Some((frame_key(id.as_str()), anchor))
}
