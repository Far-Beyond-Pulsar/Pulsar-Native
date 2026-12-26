//! Which component instances play wrote to.
//!
//! Comparing a component's value with the level's means decoding the level's
//! record again, about the cost of bringing the object in. So the writes are
//! followed as they happen, in SceneDB's change journals, and only an instance
//! that was written to is compared when its cell leaves.

use std::collections::HashSet;

use pulsar_scene_model::attachments::ComponentMeta;
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChange, Entity, World};

use super::StreamingClassRegistration;

/// The set is cleared of what is gone when it has grown to this, and then
/// each time it has doubled.
const TIDY_FROM: usize = 1024;

/// See the module doc.
#[derive(Default)]
pub(super) struct Written {
    /// One for each class that streams; `None` until the world is known.
    cursors: Option<Vec<(&'static str, ChangeCursor)>>,
    instances: HashSet<Entity>,
    tidy_at: usize,
    scratch: Vec<ComponentChange>,
}

impl Written {
    pub(super) fn contains(&self, instance: Entity) -> bool {
        self.instances.contains(&instance)
    }

    /// Read what play wrote since the last call. The first call starts to
    /// listen, when no cell is in the world yet.
    pub(super) fn follow(&mut self, world: &World) {
        let Some(cursors) = &mut self.cursors else {
            self.cursors = Some(open(world));
            return;
        };
        for (class, cursor) in cursors {
            self.scratch.clear();
            match world.read_changes(cursor, &mut self.scratch) {
                ChangeRead::Complete => self
                    .instances
                    .extend(self.scratch.iter().map(|change| change.entity)),
                // Not known which: any of the class.
                ChangeRead::Overflowed => self.instances.extend(
                    world
                        .query::<&ComponentMeta>()
                        .filter(|(_, meta)| meta.class_name == *class)
                        .map(|(instance, _)| instance),
                ),
            }
        }
        if self.instances.len() >= self.tidy_at.max(TIDY_FROM) {
            self.instances.retain(|instance| world.is_alive(*instance));
            self.tidy_at = self.instances.len() * 2;
        }
    }

    /// What was written since [`follow`](Self::follow) is the streaming's own
    /// doing.
    pub(super) fn skip(&mut self, world: &World) {
        for (_, cursor) in self.cursors.iter_mut().flatten() {
            self.scratch.clear();
            // An overflow is skipped too: the cursor is at the end after it.
            let _ = world.read_changes(cursor, &mut self.scratch);
        }
    }
}

fn open(world: &World) -> Vec<(&'static str, ChangeCursor)> {
    pulsar_plugins::registered::<StreamingClassRegistration>()
        .filter_map(|class| {
            let component = pulsar_world_registry::component_id_for_class(class.class_name)?;
            Some((class.class_name, world.open_change_cursor_id(component)))
        })
        .collect()
}
