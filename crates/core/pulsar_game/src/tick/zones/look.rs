//! What is outside a zone.

use std::collections::{BTreeMap, HashSet};

use engine_backend::scene::{is_one_servers, SceneWorldExt, Transform};
use pulsar_class::replication::{self, ReplicationComponent};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments;

use super::shared::is_on_every_server;
use super::{Zoned, EDGE, OF_A_PLAYER};
use crate::roles::RoleEntity;
use crate::save::capture::Savable;
use crate::save::track::ChangeTracker;
use crate::scripting::driver::{Going, PlayerSpawn};
use crate::zones::map::FIRST;
use crate::zones::Zone;

/// One look at what is outside.
pub(super) struct Look<'w> {
    pub zoned: &'w Zoned,
    pub world: &'w World,
    pub tracker: &'w ChangeTracker,
    pub going: BTreeMap<Zone, Going>,
    /// Objects under nothing that were looked at.
    pub seen: HashSet<Entity>,
    /// For what goes with this cut.
    pub room: usize,
}

impl Look<'_> {
    /// The zone `object` is in, if that is another one and it is well inside.
    fn elsewhere(&self, object: Entity) -> Option<Zone> {
        let Zoned { map, me, .. } = self.zoned;
        let Some(transform) = self.world.get::<Transform>(object) else {
            // It is nowhere, and belongs to whoever has it.
            return self.zoned.is_bare().then_some(FIRST);
        };
        let place = transform.load().position;
        let outside = map.area(*me).distance(place) > EDGE;
        outside.then(|| map.at(place)).filter(|zone| zone != me)
    }

    fn above_all(&self, object: Entity) -> Entity {
        let parents = std::iter::successors(Some(object), |object| self.world.parent_of(*object));
        parents.last().unwrap_or(object)
    }

    pub fn at_player(&mut self, player: replication::PlayerId, character: Entity) {
        let top = self.above_all(character);
        // Who rides with one who goes does not stay behind.
        if self.room == 0 && !self.seen.contains(&top) {
            return;
        }
        if let Some(zone) = self.elsewhere(top) {
            self.room = self.room.saturating_sub(OF_A_PLAYER);
            self.going.entry(zone).or_default().players.push(player);
            self.look_at(top);
        }
    }

    pub fn at_thing(&mut self, object: Entity) {
        if self.room > 0 && self.world.is_alive(object) {
            self.look_at(object);
        }
    }

    fn look_at(&mut self, object: Entity) {
        let top = self.above_all(object);
        if !self.seen.insert(top) {
            return;
        }
        let Some(zone) = self.elsewhere(top) else {
            return;
        };
        let world = self.world;
        let is_players =
            world.get::<RoleEntity>(top).is_some() || world.get::<PlayerSpawn>(top).is_some();
        let savable = || Savable::new(world, HashSet::new()).is(top);
        if !is_players && savable() && self.is_decided_here(top) {
            self.room = self.room.saturating_sub(1);
            self.going.entry(zone).or_default().things.push(top);
        }
    }

    /// Whether `top` is no scenery.
    fn is_decided_here(&self, top: Entity) -> bool {
        let world = self.world;
        let has = |object: Entity, is: fn(&str) -> bool| {
            let instances = attachments::instances(world, object);
            instances.iter().any(|it| {
                let meta = attachments::meta(world, *it);
                meta.is_some_and(|meta| is(&meta.class_name))
            })
        };
        let decided = |object: Entity| {
            (self.tracker.appeared.contains(&object) && !has(object, is_on_every_server))
                || world.get::<crate::net::Replicated>(object).is_some()
                || pulsar_class::world::is_class_root(world, object)
                || attachments::instances(world, object)
                    .iter()
                    .any(|it| world.get::<ReplicationComponent>(*it).is_some())
                || has(object, is_one_servers)
        };
        decided(top) || world.descendants_of(Some(top)).into_iter().any(decided)
    }
}
