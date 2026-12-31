//! Which component instances play wrote to.
//!
//! Comparing a component's value with the level's means decoding the level's
//! record again, about the cost of bringing the object in. So the writes are
//! followed as they happen, in SceneDB's change journals, and only an instance
//! that was written to is compared when its cell leaves.

use std::collections::{BTreeSet, HashSet};

use pulsar_scene_model::attachments::ComponentMeta;
use pulsar_scene_model::journal_follower::{Behind, JournalFollower};
use pulsar_scenedb::{ChangeCursor, Entity, World};

use super::plan::RULES;
use super::{
    SolidClassRegistration, StreamingClassRegistration, StreamingRole, StreamingRoleRegistration,
};

/// The set is cleared of what is gone when it has grown to this, and then
/// each time it has doubled. A guess: so few cost next to nothing.
const TIDY_FROM: usize = 1024;

/// See the module doc.
#[derive(Default)]
pub(super) struct Written {
    /// Of the classes that stream.
    journals: JournalFollower,
    instances: HashSet<Entity>,
    tidy_at: usize,
}

impl Written {
    pub(super) fn contains(&self, instance: Entity) -> bool {
        self.instances.contains(&instance)
    }

    /// Read what play wrote since the last call. The first call starts to
    /// listen, when no cell is in the world yet.
    pub(super) fn follow(&mut self, world: &World) {
        let instances = &mut self.instances;
        self.journals.catch_up(world, open, |behind| match behind {
            Behind::Entities(written) => instances.extend(written),
            // Not known which: any of these classes.
            Behind::Everything => instances.extend(all_that_stream(world)),
        });
        if self.instances.len() >= self.tidy_at.max(TIDY_FROM) {
            self.instances.retain(|instance| world.is_alive(*instance));
            self.tidy_at = self.instances.len() * 2;
        }
    }

    /// What was written since [`follow`](Self::follow) is the streaming's own
    /// doing.
    pub(super) fn skip(&mut self, world: &World) {
        self.journals.catch_up(world, open, |_| {});
    }
}

/// Whatever says how far it reaches, how solid it is, or that it does nothing.
fn classes() -> impl Iterator<Item = &'static str> {
    let reach = pulsar_plugins::registered::<StreamingClassRegistration>();
    let solid = pulsar_plugins::registered::<SolidClassRegistration>();
    let passive = pulsar_plugins::registered::<StreamingRoleRegistration>();
    let passive = passive.filter(|class| class.role == StreamingRole::Passive);
    let classes: BTreeSet<&str> = reach
        .map(|class| class.class_name)
        .chain(solid.map(|class| class.class_name))
        .chain(passive.map(|class| class.class_name))
        // A script may change a rule, and that has to leave with the object.
        .chain(RULES)
        .collect();
    classes.into_iter()
}

fn open(world: &World) -> Vec<ChangeCursor> {
    classes()
        .filter_map(pulsar_world_registry::component_id_for_class)
        .map(|component| world.open_change_cursor_id(component))
        .collect()
}

/// Every instance of a class that streams.
fn all_that_stream(world: &World) -> Vec<Entity> {
    let classes: HashSet<&str> = classes().collect();
    world
        .query::<&ComponentMeta>()
        .filter(|(_, meta)| classes.contains(meta.class_name.as_str()))
        .map(|(instance, _)| instance)
        .collect()
}
