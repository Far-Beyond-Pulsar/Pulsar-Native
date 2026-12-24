//! The tick's side of a zone (`crate::zones`): what of the level it takes,
//! what walked out of it, and what came in.
//!
//! What is in a zone is what one server alone decides: everything that has a
//! script, acts by itself (`ClassSpec::one_server`), is replicated or was made
//! in play. The rest of a level, its
//! scenery, is on every server as it is on every client.
//!
//! A thing goes when it is [`EDGE`] outside, so one that walks along the edge
//! does not go back and forth, and with all that is under it. A player goes
//! with what is theirs; one who rides goes when what they ride does.
//!
//! It goes with a cut of the world (`tick::saves::keep`), and what came is put
//! in after one, so no cut has a thing in part.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{is_one_servers, PreparedLevelFile, SceneWorldExt, Transform};
use pulsar_class::replication::{self, ReplicationComponent};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments;

use super::TickLoop;
use crate::clock::Instant;
use crate::roles::RoleEntity;
use crate::save::capture::Savable;
use crate::save::keep::{pack, unpack};
use crate::save::track::ChangeTracker;
use crate::scripting::driver::{Bundle, DriverReport, Going, PlayerSpawn};
use crate::zones::moves::{Moves, MovesCut};
use crate::zones::{Heard, Wire, Zone, ZoneError, ZoneMap};

/// How far outside its zone a thing is when it goes to the next, in metres.
const EDGE: f64 = 4.0;

/// How often the server looks for what is outside.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// The class of the component that says of an object that players have it.
const REPLICATION: &str = "ReplicationComponent";

/// A server that has one zone of its world; see the module doc.
pub(super) struct Zoned {
    map: Arc<ZoneMap>,
    me: Zone,
    moves: Moves,
    wire: Box<dyn Wire>,
    looked: Instant,
    /// Everything was looked at since the level began, not only what moves.
    looked_at_all: bool,
    /// Those of the level's objects that one zone has and not all.
    level: HashSet<String>,
    /// Those of them that ended here, wherever they began: who joins later has
    /// to be told.
    ended: BTreeSet<String>,
    /// Since the last cut.
    just_ended: Vec<String>,
    /// Why this server must stop.
    error: Option<ZoneError>,
}

impl Zoned {
    /// The store has the last cut.
    pub(super) fn moves_are_kept(&mut self) {
        self.moves.kept();
    }
}

impl TickLoop {
    /// Be the server of the zone `me` of `map`, and exchange what moves over
    /// `wire`. The server keeps its world already
    /// ([`keep_world`](Self::keep_world)), and has no level yet.
    pub(crate) fn join_zones(
        &mut self,
        map: Arc<ZoneMap>,
        me: Zone,
        wire: Box<dyn Wire>,
    ) -> Result<(), ZoneError> {
        let (known, kept) = self.saves.take_kept_zone().ok_or(ZoneError::NoStore)?;
        if known && kept.is_none() {
            return Err(ZoneError::Undivided);
        }
        let ended = kept.as_ref().map(|kept| kept.ended.clone());
        let life = uuid::Uuid::new_v4().as_u64_pair().0.max(1);
        let moves = Moves::new(Arc::clone(&map), me, kept, life)?;
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_zone(Arc::clone(&map), me);
        }
        tracing::info!(
            zone = map.name(me),
            of = map.zones().count(),
            waiting = moves.waiting(),
            "This server has a zone"
        );
        self.zoned = Some(Zoned {
            map,
            me,
            moves,
            wire,
            looked: Instant::now(),
            looked_at_all: false,
            level: HashSet::new(),
            ended: ended.unwrap_or_default(),
            just_ended: Vec::new(),
            error: None,
        });
        Ok(())
    }

    /// Whether the world is divided, and this server has a part.
    pub(super) fn zone_of_level(&self) -> Option<(Arc<ZoneMap>, Zone)> {
        let zoned = self.zoned.as_ref()?;
        Some((Arc::clone(&zoned.map), zoned.me))
    }

    /// A level is on its way whose objects `shared_out` one zone has each.
    pub(super) fn take_zone_of_level(&mut self, shared_out: HashSet<String>) {
        if let Some(zoned) = &mut self.zoned {
            zoned.level = shared_out;
        }
    }

    /// Objects of the level that players may have to be told are gone, or
    /// `None` when the world is not in zones.
    pub(crate) fn objects_of_zones(&self) -> Option<&HashSet<String>> {
        Some(&self.zoned.as_ref()?.level)
    }

    /// These of the level's objects were destroyed.
    pub(crate) fn note_ended(&mut self, objects: Vec<String>) {
        if let Some(zoned) = &mut self.zoned {
            zoned.just_ended.extend(objects.iter().cloned());
            zoned.ended.extend(objects);
        }
    }

    /// Those of the level's objects that a server before this one destroyed.
    pub(crate) fn ended_before(&self) -> Vec<String> {
        let store = self.scene_store.read_traced();
        let is_gone = |id: &&String| store.world.entity_for(id).is_none();
        match (&self.zoned, self.saves.tracker()) {
            (Some(zoned), _) => zoned.ended.iter().filter(is_gone).cloned().collect(),
            (None, Some(tracker)) => tracker
                .gone_before
                .iter()
                .filter(is_gone)
                .cloned()
                .collect(),
            (None, None) => Vec::new(),
        }
    }

    /// Why this server must stop, if its zone is not one of the others' world.
    pub fn zone_error(&self) -> Option<&ZoneError> {
        self.zoned.as_ref()?.error.as_ref()
    }

    /// Another level begins, or this one again.
    pub(super) fn zone_begins(&mut self) {
        if let Some(zoned) = &mut self.zoned {
            zoned.looked_at_all = false;
        }
    }

    /// What is outside this zone, by the one it is in; empty when it is not
    /// time to look. `now`: it is, for a cut comes, and what moved before one is
    /// not known after it.
    pub(super) fn leaving(&mut self, now: bool) -> BTreeMap<Zone, Going> {
        let Some(zoned) = &mut self.zoned else {
            return BTreeMap::new();
        };
        if !now && zoned.looked.elapsed() < LOOK_EVERY && zoned.looked_at_all {
            return BTreeMap::new();
        }
        profiling::profile_scope!("TickLoop::leaving");
        zoned.looked = Instant::now();
        let store = self.scene_store.read_traced();
        let world = &store.world;
        // Also what moved since the tick read the changes: the cut takes them.
        self.saves.follow(world);
        let Some(tracker) = self.saves.tracker() else {
            return BTreeMap::new();
        };
        let mut look = Look {
            zoned,
            world,
            tracker,
            going: BTreeMap::new(),
            seen: HashSet::new(),
        };
        if let Some(driver) = &self.scripts {
            let driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            for (player, character) in driver.characters() {
                look.at_player(player, character);
            }
        }
        if look.zoned.looked_at_all {
            let recent = tracker.recent.iter();
            let recent = recent.flat_map(|r| [&r.moved, &r.appeared, &r.reparented]);
            recent.flatten().for_each(|object| look.at_thing(*object));
        } else {
            let all = world.children_of(None);
            all.into_iter().for_each(|object| look.at_thing(object));
        }
        let going = look.going;
        zoned.looked_at_all = true;
        going
    }

    /// Take what is `leaving` out of the world: the cut that is made now is of
    /// the world without it. Returns the players among them, by who they are.
    pub(super) fn depart(&mut self, leaving: BTreeMap<Zone, Going>) -> Vec<String> {
        let (Some(zoned), Some(driver)) = (&mut self.zoned, &self.scripts) else {
            return Vec::new();
        };
        let mut players = Vec::new();
        let mut report = DriverReport::default();
        for (to, going) in leaving {
            let bundle = {
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                let mut store = self.scene_store.write_traced();
                driver.send_away(&mut store.world, &going, &mut report)
            };
            if bundle.is_empty() {
                continue;
            }
            tracing::debug!(
                to = zoned.map.name(to),
                players = bundle.players.len(),
                objects = bundle.things.objects.len(),
                "Goes to another zone"
            );
            players.extend(bundle.players.keys().cloned());
            match serde_json::to_vec(&bundle) {
                Ok(json) => zoned.moves.send(to, pack(json).into()),
                // A capture is read from values that JSON has.
                Err(error) => tracing::error!("What went to another zone is lost: {error}"),
            }
        }
        self.script_stats.absorb(&report);
        players
    }

    /// What the cut that is made now has to have of other zones.
    /// `went` are the players who go with it.
    pub(super) fn cut_moves(&mut self, went: &[String]) -> Option<MovesCut> {
        let zoned = self.zoned.as_mut()?;
        Some(MovesCut {
            went: went.to_vec(),
            ended: std::mem::take(&mut zoned.just_ended),
            ..zoned.moves.cut()
        })
    }

    /// Take in what came, and send what may go.
    pub(super) fn advance_zone(&mut self) {
        let Some(zoned) = &mut self.zoned else {
            return;
        };
        profiling::profile_scope!("TickLoop::advance_zone");
        // What comes needs a level to come to.
        if self.levels.current_level().is_none() || zoned.error.is_some() {
            return;
        }
        let mut parcels = Vec::new();
        for (zone, heard) in zoned.wire.listen() {
            match heard {
                Heard::Met => {
                    if let Some(hello) = zoned.moves.met(zone) {
                        zoned.wire.say(zone, hello);
                    }
                }
                Heard::Lost => zoned.moves.lost(zone),
                Heard::Word(word) => match zoned.moves.hear(zone, word) {
                    Ok(parcel) => parcels.extend(parcel.map(|parcel| (zone, parcel))),
                    Err(error) => zoned.error = Some(error),
                },
            }
        }
        let Zoned { moves, wire, .. } = zoned;
        moves.say(|zone, word| wire.say(zone, word));
        let Some(driver) = &self.scripts else {
            return;
        };
        let mut report = DriverReport::default();
        for (zone, parcel) in parcels {
            let from = zoned.map.name(zone);
            let bundle: Bundle = match unpack(from, &parcel) {
                Ok(bundle) => bundle,
                Err(error) => {
                    tracing::error!(from, "What came from another zone is lost: {error}");
                    continue;
                }
            };
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            let mut store = self.scene_store.write_traced();
            driver.take_in(&mut store.world, bundle, &mut report);
        }
        self.script_stats.absorb(&report);
    }

    /// How many parcels are on their way from here.
    #[cfg(test)]
    pub(crate) fn parcels_waiting(&self) -> usize {
        self.zoned.as_ref().map_or(0, |zoned| zoned.moves.waiting())
    }
}

/// One look at what is outside.
struct Look<'w> {
    zoned: &'w Zoned,
    world: &'w World,
    tracker: &'w ChangeTracker,
    going: BTreeMap<Zone, Going>,
    /// Objects under nothing that were looked at.
    seen: HashSet<Entity>,
}

impl Look<'_> {
    /// The zone `object` is in, if that is another one and it is well inside.
    fn elsewhere(&self, object: Entity) -> Option<Zone> {
        let place = self.world.get::<Transform>(object)?.load().position;
        let Zoned { map, me, .. } = self.zoned;
        let outside = map.area(*me).distance(place) > EDGE;
        outside.then(|| map.at(place)).filter(|zone| zone != me)
    }

    fn above_all(&self, object: Entity) -> Entity {
        let parents = std::iter::successors(Some(object), |object| self.world.parent_of(*object));
        parents.last().unwrap_or(object)
    }

    fn at_player(&mut self, player: replication::PlayerId, character: Entity) {
        let top = self.above_all(character);
        if let Some(zone) = self.elsewhere(top) {
            self.going.entry(zone).or_default().players.push(player);
            self.at_thing(top);
        }
    }

    fn at_thing(&mut self, object: Entity) {
        if !self.world.is_alive(object) {
            return;
        }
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
            self.going.entry(zone).or_default().things.push(top);
        }
    }

    /// Whether `top` is no scenery.
    fn is_decided_here(&self, top: Entity) -> bool {
        let world = self.world;
        let decided = |object: Entity| {
            self.tracker.appeared.contains(&object)
                || world.get::<crate::net::Replicated>(object).is_some()
                || pulsar_class::world::is_class_root(world, object)
                || attachments::instances(world, object).iter().any(|it| {
                    world.get::<ReplicationComponent>(*it).is_some()
                        || attachments::meta(world, *it)
                            .is_some_and(|meta| is_one_servers(&meta.class_name))
                })
        };
        decided(top) || world.descendants_of(Some(top)).into_iter().any(decided)
    }
}

/// Leave out of `level` what another zone than `me` has. Returns the ids of all
/// that one zone has and not every one.
pub(super) fn take_part(level: &mut PreparedLevelFile, map: &ZoneMap, me: Zone) -> HashSet<String> {
    let records = level.component_records(&|_| true);
    let decided = |id: &str| {
        let records = records.get(id).into_iter().flatten();
        let mut classes = records.map(|record| record.class_name.as_str());
        classes.any(|class| {
            class == pulsar_class::CLASS_INSTANCE || class == REPLICATION || is_one_servers(class)
        })
    };
    let parents: std::collections::HashMap<&str, Option<&str>> = level
        .objects()
        .iter()
        .map(|object| (object.id.as_str(), object.parent.as_deref()))
        .collect();
    let above_all = |id: &str| -> String {
        let mut top = id;
        // No longer than there are objects, whatever the file says.
        for _ in 0..parents.len() {
            match parents.get(top).copied().flatten() {
                Some(parent) if parents.contains_key(parent) => top = parent,
                _ => break,
            }
        }
        top.to_owned()
    };
    let elsewhere: HashSet<&str> = level
        .objects()
        .iter()
        .filter(|object| map.at(object.transform.position) != me)
        .map(|object| object.id.as_str())
        .collect();
    let shared_out: HashSet<String> = level
        .objects()
        .iter()
        .filter(|object| decided(&object.id))
        .map(|object| above_all(&object.id))
        .collect();
    let (mut all, mut gone) = (HashSet::new(), HashSet::new());
    for object in level.objects() {
        let top = above_all(&object.id);
        if !shared_out.contains(&top) {
            continue;
        }
        all.insert(object.id.clone());
        if elsewhere.contains(top.as_str()) {
            gone.insert(object.id.clone());
        }
    }
    level.patch_objects(&|object| gone.contains(&object.id), Vec::new());
    all
}

/// A class that is renamed must be renamed here.
#[cfg(test)]
#[test]
fn the_replication_component_has_this_name() {
    let classes = pulsar_world_registry::registered_world_component_classes();
    assert!(classes.into_iter().any(|class| class == REPLICATION));
}
