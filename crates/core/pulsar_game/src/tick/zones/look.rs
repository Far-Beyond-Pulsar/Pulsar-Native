//! What is outside a zone.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::{is_one_servers, SceneWorldExt};
use pulsar_class::replication::{self, Copied, ReplicationComponent};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::aboard::{rooms, Aboard, Rooms};
use pulsar_world_registry::pulsar_scene_model::attachments;

use super::frames::Loose;
use super::shared::is_on_every_server;
use super::{Zoned, AT_ONCE, EDGE, OF_A_PLAYER};
use crate::net::NetSession;
use crate::roles::RoleEntity;
use crate::save::capture::Savable;
use crate::save::track::ChangeTracker;
use crate::scripting::driver::{Going, PlayerSpawn};
use crate::zones::grounds::{is_frame_of, Grounds};
use crate::zones::map::{Ground, FIRST};
use crate::zones::Zone;

/// Rooms in rooms past this many are not followed further out.
const DEEPEST: usize = 8;

/// One look at what is outside.
pub(super) struct Look<'w> {
    pub zoned: &'w Zoned,
    /// Who knows whose the copies are.
    pub net: Option<&'w NetSession>,
    /// What things are in without being under it, such as ships.
    pub rooms: Vec<Box<dyn Rooms>>,
    /// What is in each of those that are in nothing else. Only looked for when
    /// one goes.
    pub aboard: OnceCell<HashMap<Entity, Vec<Entity>>>,
    pub world: &'w World,
    pub grounds: Grounds<'w>,
    /// Everything is looked at, not only what moved.
    pub all: bool,
    pub tracker: &'w ChangeTracker,
    pub going: BTreeMap<Zone, Going>,
    /// Objects that go by themselves, and were looked at with all that is in
    /// them.
    pub seen: HashSet<Entity>,
    /// For what goes with this cut.
    pub room: usize,
    /// Zones that nothing goes to now, for too much waits there.
    pub full: BTreeSet<Zone>,
    /// Something is outside and stays, because of that.
    pub held_back: bool,
}

impl<'w> Look<'w> {
    pub fn new(
        zoned: &'w Zoned,
        net: Option<&'w NetSession>,
        world: &'w World,
        tracker: &'w ChangeTracker,
    ) -> Self {
        Self {
            zoned,
            net,
            rooms: rooms(world),
            aboard: OnceCell::new(),
            world,
            grounds: Grounds::new(world, &zoned.map),
            all: true,
            tracker,
            going: BTreeMap::new(),
            seen: HashSet::new(),
            room: AT_ONCE,
            full: zoned.moves.full(),
            held_back: false,
        }
    }

    /// What is on the frames of the map without being under them, and where: all
    /// that goes from zone to zone by itself.
    pub fn loose_on_frames(&self) -> Vec<Loose> {
        let mut loose = Vec::new();
        let mut folders = vec![None];
        while let Some(folder) = folders.pop() {
            for object in self.world.children_of(folder) {
                if is_frame_of(&self.zoned.map, self.world, object) {
                    continue;
                }
                if self.zoned.folders.has(self.world, object) {
                    folders.push(Some(object));
                    continue;
                }
                let on = self.grounds.of(object).map(|on| on.ground);
                let Some(on) = on.filter(|on| *on != Ground::Level) else {
                    continue;
                };
                if !self.is_a_players(object) && !self.goes_by_itself(object) {
                    continue;
                }
                let place = self.grounds.transform_on(object, on);
                let was = world_transform_of(self.world, object).map(|it| it.position.into());
                if let (Some(place), Some(was)) = (place, was) {
                    loose.push(Loose {
                        object,
                        on,
                        place,
                        was,
                    });
                }
            }
        }
        loose
    }

    /// The zone `object` is in, if that is another one and it is well inside.
    fn elsewhere(&self, object: Entity) -> Option<Zone> {
        let Zoned { me, .. } = self.zoned;
        if self.is_copy(object) {
            // Whoever has the ship is to have who boards it.
            if let Some(zone) = self.net.and_then(|net| net.zone_of_copy(object)) {
                return Some(zone);
            }
        }
        if self.grounds.of(object).is_none() {
            // It is nowhere, and belongs to whoever has it.
            return self.zoned.is_bare().then_some(FIRST);
        }
        self.grounds.elsewhere(object, *me, EDGE)
    }

    /// The zone that `object` is to go to now.
    fn goes_to(&mut self, object: Entity) -> Option<Zone> {
        let zone = self.elsewhere(object)?;
        let is_full = self.full.contains(&zone);
        self.held_back |= is_full;
        (!is_full).then_some(zone)
    }

    /// What `object` goes with.
    fn top_of(&self, object: Entity) -> Entity {
        self.zoned.folders.top_of(self.world, object)
    }

    fn is_copy(&self, object: Entity) -> bool {
        self.world.get::<Copied>(object).is_some()
    }

    /// What `object` itself is in, if that goes from zone to zone. What stands
    /// still on every server, such as a station, takes nothing along.
    fn around(&self, object: Entity) -> Option<Entity> {
        let mut rooms = self.rooms.iter();
        let Aboard { of, leaving } = rooms.find_map(|it| it.around(self.world, object))?;
        let top = self.top_of(of);
        if self.zoned.folders.has(self.world, top) {
            // Such as a planet: it stays, and what is on it goes by itself.
            return None;
        }
        let goes = if self.is_copy(top) {
            // Who only stands in the doorway of another zone's is not in it.
            !leaving
        } else {
            self.is_a_players(top) || self.goes_by_itself(top)
        };
        goes.then_some(top)
    }

    /// The outermost thing that `object` goes with: the one it is under, or what
    /// that is in.
    fn lead_of(&self, object: Entity) -> Entity {
        let mut lead = self.top_of(object);
        if self.rooms.is_empty() {
            return lead;
        }
        for _ in 0..DEEPEST {
            match self.around(lead) {
                Some(outer) if outer != lead => lead = outer,
                _ => break,
            }
        }
        lead
    }

    /// What is in `lead` and in what is in it.
    fn aboard(&self, lead: Entity) -> Vec<Entity> {
        let aboard = self.aboard.get_or_init(|| {
            let mut all = Vec::new();
            for rooms in &self.rooms {
                rooms.all_aboard(self.world, &mut all);
            }
            all.sort_unstable_by_key(|object| object.bits());
            all.dedup();
            let mut aboard: HashMap<Entity, Vec<Entity>> = HashMap::new();
            // What is under another thing goes with that.
            for object in all.into_iter().filter(|it| self.top_of(*it) == *it) {
                let lead = self.lead_of(object);
                if lead != object {
                    aboard.entry(lead).or_default().push(object);
                }
            }
            aboard
        });
        aboard.get(&lead).cloned().unwrap_or_default()
    }

    pub fn at_player(&mut self, player: replication::PlayerId, character: Entity) {
        let top = self.lead_of(character);
        // Who rides with one who goes does not stay behind.
        if self.room == 0 && !self.seen.contains(&top) {
            return;
        }
        if let Some(zone) = self.goes_to(top) {
            self.room = self.room.saturating_sub(OF_A_PLAYER);
            self.going.entry(zone).or_default().players.push(player);
            self.look_at(top);
        }
    }

    /// Look at `object`, or at each thing in it if it is a folder that things
    /// of several zones are in.
    pub fn at_thing(&mut self, object: Entity) {
        if self.room == 0 || !self.world.is_alive(object) {
            return;
        }
        if !self.zoned.folders.has(self.world, object) {
            return self.look_at(object);
        }
        // What is on a frame did not move because that did.
        if !self.all && is_frame_of(&self.zoned.map, self.world, object) {
            return;
        }
        for inside in self.world.children_of(Some(object)) {
            self.at_thing(inside);
        }
    }

    fn look_at(&mut self, object: Entity) {
        let lead = self.lead_of(object);
        if !self.seen.insert(lead) {
            return;
        }
        let Some(zone) = self.goes_to(lead) else {
            return;
        };
        // All that is in it goes with the same cut, however much that is.
        for thing in std::iter::once(lead).chain(self.aboard(lead)) {
            if !self.is_a_players(thing) && self.goes_by_itself(thing) {
                self.room = self.room.saturating_sub(1);
                self.going.entry(zone).or_default().things.push(thing);
            }
        }
    }

    /// Whether `top` goes where its player does.
    fn is_a_players(&self, top: Entity) -> bool {
        let world = self.world;
        world.get::<RoleEntity>(top).is_some() || world.get::<PlayerSpawn>(top).is_some()
    }

    /// Whether `top`, which is no player's, is this zone's to send.
    fn goes_by_itself(&self, top: Entity) -> bool {
        Savable::new(self.world, HashSet::new()).is(top) && self.is_decided_here(top)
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
