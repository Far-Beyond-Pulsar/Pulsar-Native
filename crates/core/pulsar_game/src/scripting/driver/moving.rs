//! What leaves for another zone, and what comes from one (`crate::zones`).
//!
//! Things and players go the way a player leaves and comes back
//! (`returning`): captured whole, taken out of the world, and put into the
//! next one with the ids they had and their variables restored around
//! `begin_play`. Their scripts end here and begin there; what those only do
//! for that, spawning, is dropped on both sides, because nothing was
//! destroyed and nothing is new.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use engine_backend::scene::hierarchy_transform::{
    from_matrix, local_for_entity, local_for_world, parent_matrix, to_matrix, world_transform_of,
    write_transforms,
};
use engine_backend::scene::{PreparedLevelFile, SceneWorldExt};
use pulsar_class::replication::{self, PlayerId};
use pulsar_scenedb::{Entity, World};
use pulsar_traits::builtin::PLAYER_CHARACTER_ROLE;
use pulsar_world_registry::pulsar_scene_model::aboard;
use pulsar_world_registry::pulsar_scene_model::piloted::{Piloted, Stand};
use serde::{Deserialize, Serialize};

use super::returning::object_of;
use super::roles::player_start;
use super::world_commands::discard_commands;
use super::{DriverReport, ScriptDriver};
use crate::save::capture::Savable;
use crate::save::encode::encode_player;
use crate::save::format::{SaveData, TransformState};
use crate::save::restore::patch_level;
use crate::scripting::commands::WorldCommand;
use crate::zones::runs::Runs;
use crate::zones::{Zone, ZoneMap};

/// What goes from one zone to another at once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Bundle {
    /// Players, by who they are, each with what is theirs.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub players: BTreeMap<String, SaveData>,
    /// What is no player's.
    pub things: SaveData,
    /// Where those of `things` that are in a folder stand in the world, by
    /// their ids: the folder may stand elsewhere in the other zone, or be gone.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, TransformState>,
    /// The players who own some of those, by who they are.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub owners: BTreeMap<String, String>,
    /// How far the players' characters are with what the players asked of
    /// them, and how they stood then.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub stood: BTreeMap<String, Stood>,
    /// Where the players' characters are in what goes with them: it may have
    /// gone on when they are put in.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub aboard: BTreeMap<String, InRoom>,
    /// Objects of the level that ended in a zone that gives up all it has.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub ended: BTreeSet<String>,
}

/// How a character stood after a step (`pulsar_scene_model::piloted`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Stood {
    number: u32,
    /// The frame `position` and `stance` are in; none: the world.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frame: Option<u64>,
    position: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stance: Option<[f32; 4]>,
    velocity: [f32; 2],
    vertical: f32,
    grounded: bool,
    height: f32,
    #[serde(default)]
    sinks: f32,
}

/// Where something is in the room of another thing (`pulsar_scene_model::aboard`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct InRoom {
    /// The id of that one.
    of: String,
    /// In its axes.
    at: TransformState,
}

impl InRoom {
    fn find(world: &World, object: Entity) -> Option<Self> {
        let mut rooms = aboard::rooms(world).into_iter();
        let of = rooms.find_map(|rooms| rooms.around(world, object))?.of;
        let at = local_for_world(world, Some(of), &world_transform_of(world, object)?);
        Some(Self {
            of: world.stable_id_of(of)?.to_owned(),
            at: TransformState::of(&at)?,
        })
    }

    /// Put `object` there, if what it is in is here.
    fn put(&self, world: &World, object: Entity) {
        let Some(of) = world.entity_for(&self.of) else {
            return;
        };
        let place = parent_matrix(world, Some(of)) * to_matrix(&self.at.value());
        let local = local_for_entity(world, object, from_matrix(place));
        if TransformState::of(&local).is_some() {
            write_transforms(world, &[(object, local)]);
        }
    }
}

impl Stood {
    fn of(world: &World, character: Entity) -> Option<Self> {
        let (number, stand) = world.get::<Piloted>(character)?.stand()?;
        let Stand {
            frame,
            position,
            stance,
            velocity,
            vertical,
            grounded,
            height,
            sinks,
        } = stand;
        Some(Self {
            number,
            frame,
            position,
            stance,
            velocity,
            vertical,
            grounded,
            height,
            sinks,
        })
    }

    /// The character on the server that has it now.
    pub fn go_on(self) -> Piloted {
        let stand = Stand {
            frame: self.frame,
            position: self.position,
            stance: self.stance,
            velocity: self.velocity,
            vertical: self.vertical,
            grounded: self.grounded,
            height: self.height,
            sinks: self.sinks,
        };
        Piloted::followed_from(self.number, stand)
    }
}

/// Which zone this server has, and what it did about others since someone
/// asked.
pub(super) struct InZone {
    map: Arc<ZoneMap>,
    me: Zone,
    /// The objects that went on in others, by their ids.
    gone_on: HashSet<String>,
    /// Those that came from others.
    came: Vec<String>,
    /// How the characters stood of players who are to be put in.
    stood: HashMap<String, Stood>,
    /// And where they are in what they came with.
    aboard: HashMap<String, InRoom>,
}

impl InZone {
    fn has_start(&self, roles: &pulsar_traits::WorldRoles) -> bool {
        let start = player_start(roles, PLAYER_CHARACTER_ROLE);
        self.map.begins_with(start) == self.me
    }
}

impl Bundle {
    pub fn is_empty(&self) -> bool {
        self.players.is_empty() && self.things.objects.is_empty() && self.ended.is_empty()
    }
}

/// What is to go to one zone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Going {
    pub players: Vec<PlayerId>,
    /// Objects under nothing else but folders that stay
    /// ([`Folders`](crate::zones::folders::Folders)), each with all that is
    /// under it.
    pub things: Vec<Entity>,
}

impl ScriptDriver {
    /// This server has the zone `me` of `map`.
    pub(crate) fn set_zone(&mut self, map: Arc<ZoneMap>, me: Zone) {
        self.number_spawns_from(u64::from(me.0) + 1);
        self.zone = Some(InZone {
            map,
            me,
            gone_on: HashSet::new(),
            came: Vec::new(),
            stood: HashMap::new(),
            aboard: HashMap::new(),
        });
    }

    /// The borders are those of `map` now.
    pub(crate) fn set_zone_map(&mut self, map: Arc<ZoneMap>) {
        if let Some(zone) = &mut self.zone {
            zone.map = map;
        }
    }

    /// The ids of what went on in other zones since the last call.
    pub(crate) fn take_gone_on(&mut self) -> HashSet<String> {
        let zone = self.zone.as_mut();
        zone.map(|zone| std::mem::take(&mut zone.gone_on))
            .unwrap_or_default()
    }

    /// `save` is in this world now.
    pub(super) fn note_came(&mut self, save: &SaveData) {
        let networked = self.is_networked();
        if let Some(zone) = self.zone.as_mut().filter(|_| networked) {
            zone.came.extend(save.objects.keys().cloned());
        }
    }

    /// The ids of what came from other zones since the last call.
    pub(crate) fn take_came(&mut self) -> Vec<String> {
        let zone = self.zone.as_mut();
        zone.map(|zone| std::mem::take(&mut zone.came))
            .unwrap_or_default()
    }

    /// How the character of `identity`, who came from another zone, stood
    /// there; once.
    pub(crate) fn take_stood(&mut self, identity: &str) -> Option<Stood> {
        self.zone.as_mut()?.stood.remove(identity)
    }

    /// Put the character of `player`, who came from another zone in a ship, at
    /// their `place` in it: it flew on since.
    pub(super) fn put_aboard(&self, world: &World, place: &InRoom, player: PlayerId) {
        if let Some(character) = self.character_of(player) {
            place.put(world, character);
        }
    }

    /// Where the character of `identity` was in what they came with.
    pub(super) fn take_aboard(&mut self, identity: &str) -> Option<InRoom> {
        self.zone.as_mut()?.aboard.remove(identity)
    }

    /// Whether `player`, of whom nothing is here, plays in another zone: only
    /// the one with the level's start takes in who is new, and it knows who
    /// was.
    pub(super) fn plays_elsewhere(&self, world: &World, player: PlayerId) -> bool {
        let identity = replication::identity_of(world, player);
        let (Some(zone), Some(identity)) = (&self.zone, identity) else {
            return false;
        };
        if self.records.contains_key(identity) {
            return false;
        }
        !zone.has_start(&self.world_roles) || self.went_on(identity)
    }

    /// Whether the zone this server has is the one with the level's start.
    pub(crate) fn has_start(&self) -> bool {
        let zone = self.zone.as_ref();
        zone.is_some_and(|zone| zone.has_start(&self.world_roles))
    }

    /// The players on other machines who play here, each with their character.
    pub(crate) fn characters(&self) -> impl Iterator<Item = (PlayerId, Entity)> + '_ {
        let here = self.players_here().iter();
        here.filter_map(|player| Some((*player, self.character_of(*player)?)))
    }

    /// The players who play here and have no character.
    pub(crate) fn without_character(&self) -> impl Iterator<Item = PlayerId> + '_ {
        let here = self.players_here().iter().copied();
        here.filter(|player| self.character_of(*player).is_none())
    }

    /// Take what is `going` out of the world.
    pub(crate) fn send_away(
        &mut self,
        world: &mut World,
        going: &Going,
        report: &mut DriverReport,
    ) -> Bundle {
        profiling::profile_scope!("Script::send_away");
        let mut scope = self.command_scope();
        let mut bundle = Bundle::default();
        // First: one of them may sit in one of the things.
        for player in &going.players {
            let Some(who) = replication::identity_of(world, *player).map(str::to_owned) else {
                continue;
            };
            let character = self.character_of(*player);
            if let Some(stood) = character.and_then(|it| Stood::of(world, it)) {
                bundle.stood.insert(who.clone(), stood);
            }
            if let Some(place) = character.and_then(|it| InRoom::find(world, it)) {
                bundle.aboard.insert(who.clone(), place);
            }
            self.see_off(world, *player, true, report);
            self.players.plays_elsewhere(*player);
            // Who has nothing goes too: they are to play there.
            let record = self.records.remove(&who).unwrap_or_default();
            bundle.players.insert(who, SaveData::clone(&record));
        }
        self.send_things(world, &going.things, &mut bundle, report);
        // What ending them spawned is not: they go on.
        let commands = scope.take().into_iter();
        let (spawns, others): (Vec<_>, Vec<_>) =
            commands.partition(|command| matches!(command, WorldCommand::Spawn { .. }));
        discard_commands(world, spawns);
        self.apply_commands(world, others, report);
        discard_commands(world, scope.finish());
        let networked = self.is_networked();
        if let Some(zone) = self.zone.as_mut().filter(|_| networked) {
            let players = bundle.players.values();
            let went = players.chain([&bundle.things]);
            let went = went.flat_map(|save| save.objects.keys().cloned());
            zone.gone_on.extend(went);
        }
        bundle
    }

    fn send_things(
        &mut self,
        world: &mut World,
        roots: &[Entity],
        bundle: &mut Bundle,
        report: &mut DriverReport,
    ) {
        if roots.is_empty() {
            return;
        }
        let mut objects = HashSet::new();
        for root in roots {
            objects.insert(*root);
            objects.extend(world.descendants_of(Some(*root)));
        }
        let savable = Savable::new(world, HashSet::new());
        let mut capture = self.capture_of(world, &savable, &objects);
        for root in roots {
            let owner = replication::owner_of(world, *root);
            let owner = owner.and_then(|owner| replication::identity_of(world, owner));
            if let (Some(id), Some(owner)) = (world.stable_id_of(*root), owner) {
                bundle.owners.insert(id.to_owned(), owner.to_owned());
            }
            let folder = world.parent_of(*root);
            let place = folder.and_then(|_| world_transform_of(world, *root));
            let place = place.and_then(|place| TransformState::of(&place));
            if let (Some(id), Some(place)) = (world.stable_id_of(*root), place) {
                bundle.places.insert(id.to_owned(), place);
            }
        }
        for root in roots {
            self.take_out(world, *root, report);
        }
        // What a script took from them as they ended stays.
        let went = |id: &str| world.entity_for(id).is_none();
        capture.objects.retain(|id, _| went(id));
        capture.scripts.retain(|(id, _)| went(object_of(id)));
        bundle.things = encode_player(&capture, &self.registry);
    }

    /// End the scripts of `root` and what is under it, and take them out of
    /// the world. They are not destroyed, and nobody is told they were.
    pub(super) fn take_out(&mut self, world: &mut World, root: Entity, report: &mut DriverReport) {
        if !world.is_alive(root) {
            return;
        }
        let mut tree = vec![root];
        tree.extend(world.descendants_of(Some(root)));
        for object in tree {
            self.stop(world, object, report);
        }
        world.despawn_tree(root);
    }

    /// What this server runs, for the other zones to compare.
    pub(crate) fn runs(&self) -> Runs {
        Runs::of(&self.registry, pulsar_content::current().as_ref())
    }

    /// Whether [`take_in`](Self::take_in) can make every object of `bundle`,
    /// and why not. Nothing is in the world yet, so the zone it is from may
    /// keep it.
    pub(crate) fn can_take_in(&self, bundle: &Bundle) -> Result<(), String> {
        profiling::profile_scope!("Script::can_take_in");
        for save in bundle.players.values().chain([&bundle.things]) {
            let mut objects = PreparedLevelFile::empty(&self.registry);
            patch_level(&mut objects, save);
            objects.validate().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Put what came from another zone into the world. A player who came is
    /// put in when they are seated here, as one who comes back.
    pub(crate) fn take_in(&mut self, world: &mut World, bundle: Bundle, report: &mut DriverReport) {
        profiling::profile_scope!("Script::take_in");
        for (who, record) in bundle.players {
            if let Some(zone) = &mut self.zone {
                // Of another time they came.
                zone.aboard.remove(&who);
            }
            if let Some(player) = replication::player_of(world, &who) {
                self.players.plays_here(player);
            }
            self.receive_record(who, Arc::new(record));
        }
        if let Some(zone) = &mut self.zone {
            zone.stood.extend(bundle.stood);
            zone.aboard.extend(bundle.aboard);
        }
        if !bundle.things.objects.is_empty() {
            let owners: BTreeMap<String, PlayerId> = (bundle.owners.into_iter())
                .filter_map(|(id, who)| Some((id, replication::player_of(world, &who)?)))
                .collect();
            let owner = |id: &str| owners.get(id).copied();
            if !self.put_in(world, bundle.things, None, &owner, report) {
                return;
            }
            // Before their scripts begin, which is when their state is read
            // from the world again.
            for (id, place) in bundle.places {
                let Some(object) = world.entity_for(&id) else {
                    continue;
                };
                let place = place.value();
                // The folder stands the same here. Its place in it is exact, and
                // one that is worked out again is not.
                if world_transform_of(world, object) == Some(place) {
                    continue;
                }
                // In a folder with a scale of 0 on an axis no place in it gives
                // this one: it keeps the one it had in the folder.
                let local = local_for_entity(world, object, place);
                if TransformState::of(&local).is_some() {
                    write_transforms(world, &[(object, local)]);
                }
            }
        }
    }
}
