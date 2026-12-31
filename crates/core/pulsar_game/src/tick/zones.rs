//! The tick's side of a zone (`crate::zones`): what of the level it takes,
//! what walked out of it, and what came in.
//!
//! What is in a zone is what one server alone decides: everything that has a
//! script, acts by itself (`ClassSpec::one_server`), is replicated or was made
//! in play. The rest of a level, its
//! scenery, is on every server as it is on every client. So is what all of them
//! share (`shared`), like the time of day.
//!
//! A thing goes when it is [`EDGE`] outside, so one that walks along the edge
//! does not go back and forth, and with all that is under it. The folder it is
//! in is in every zone and stays (`crate::zones::folders`). A player goes
//! with what is theirs; one who rides goes when what they ride does. So does
//! what is loose in a ship (`pulsar_scene_model::aboard`): the ship and all in
//! it go with one cut, and who boards a ship of another zone goes to that zone.
//!
//! It goes with a cut of the world (`tick::saves::keep`), and what came is put
//! in after one, so no cut has a thing in part. A server that was away takes in
//! nothing until its logs (`logs`) are as those of the others, or who comes might
//! stand in ground that was dug away.

mod arrivals;
mod frames;
mod logs;
mod look;
mod part;
mod report;
mod search;
mod shared;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::level_streaming::{layers, Unloaded};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::SceneWorldExt;

use arrivals::Arrivals;
use frames::Frames;
use logs::Logs;
use look::Look;
pub(super) use part::{take_part, Part};
use search::Finding;
use shared::Shared;

use super::TickLoop;
use crate::clock::Instant;
use crate::save::format::SaveData;
use crate::save::keep::{pack, unpack};
use crate::scripting::driver::{Bundle, DriverReport, Going};
use crate::zones::folders::Folders;
use crate::zones::map::FIRST;
use crate::zones::moves::{Moves, MovesCut, Word};
use crate::zones::{Heard, Wire, Zone, ZoneError, ZoneMap};

/// How far outside its zone a thing is when it goes to the next, in metres.
const EDGE: f64 = 4.0;

/// How often the server looks for what is outside.
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// How often it also looks at what did not move, if the map has moving frames.
const LOOK_OVER: Duration = Duration::from_secs(5);

/// What goes with one cut: so many things, each with all that is under it, and
/// a player counts as [`OF_A_PLAYER`]. When half a zone goes, nobody is to wait
/// for it.
const AT_ONCE: usize = 300;
const OF_A_PLAYER: usize = 6;

/// A server that has one zone of its world; see the module doc.
pub(super) struct Zoned {
    map: Arc<ZoneMap>,
    me: Zone,
    moves: Moves,
    wire: Box<dyn Wire>,
    looked: Instant,
    /// When everything was looked at.
    looked_over: Instant,
    /// Everything was looked at since the level began, not only what moves.
    looked_at_all: bool,
    /// Zones that so much waits for that nothing more goes there.
    full: BTreeSet<Zone>,
    /// Something is outside and stays, because of that.
    held_back: bool,
    /// Those of the level's objects that one zone has and not all.
    level: HashSet<String>,
    /// The folders of the level those are in.
    folders: Folders,
    /// Who moves each of the map's frames.
    leads: Vec<Zone>,
    /// Those of them that ended here, wherever they began: who joins later has
    /// to be told.
    ended: BTreeSet<String>,
    /// Since the last cut.
    just_ended: Vec<String>,
    ended_went: Vec<String>,
    /// Heard before the map had who said it.
    early: Vec<(Zone, Heard)>,
    arrivals: Arrivals,
    /// Of a zone without ground: who is not here and left something.
    away: Away,
    /// Whether something was found the last time that has to go, and whether
    /// anyone is away; `None`: it was not looked since something came.
    found: Option<bool>,
    left_something: Option<bool>,
    /// Those of `ended` that another zone told of, for the players.
    told_of_ended: Vec<String>,
    shared: Shared,
    frames: Frames,
    logs: Logs,
    finding: Finding,
    /// Why this server must stop.
    error: Option<ZoneError>,
}

/// What a zone that gives up all it has knows of those who are away.
enum Away {
    /// To be asked for.
    Unknown,
    Asked,
    /// To go with the next cut.
    These(Vec<(String, SaveData)>),
    Nobody,
}

impl Zoned {
    /// The store has the last cut.
    pub(super) fn moves_are_kept(&mut self) {
        self.moves.kept();
        self.logs.kept();
    }

    /// Whether it is to give up all it has.
    fn is_bare(&self) -> bool {
        self.map.is_bare(self.me)
    }

    /// What was found out about whether it has anything does not hold.
    fn look_again(&mut self) {
        (self.found, self.left_something) = (None, None);
        if !matches!(self.away, Away::These(_)) {
            self.away = Away::Unknown;
        }
    }

    /// Add to `bundle`, for the first zone, what is not in the world: who is
    /// away, unless they are among `here` by now, and what ended.
    fn give_rest(&mut self, here: &HashSet<String>, bundle: &mut Bundle) {
        bundle.ended = std::mem::take(&mut self.ended);
        self.ended_went.extend(bundle.ended.iter().cloned());
        if let Away::These(away) = &mut self.away {
            let away = std::mem::take(away).into_iter();
            for (who, record) in away.filter(|(who, _)| !here.contains(who)) {
                bundle.players.entry(who).or_insert(record);
            }
            self.away = Away::Unknown;
        }
    }

    /// Say which zones too much waits for, when that changes.
    fn note_full(&mut self, full: BTreeSet<Zone>) {
        for zone in full.difference(&self.full) {
            tracing::warn!(
                zone = self.map.name(*zone),
                "So much waits for this zone that what goes there stays here until it takes something: is its server running?"
            );
        }
        for zone in self.full.difference(&full) {
            tracing::info!(zone = self.map.name(*zone), "Things go to this zone again");
        }
        self.full = full;
    }

    /// Whether there is more to go than what is outside.
    pub(super) fn has_more_to_give(&self) -> bool {
        self.is_bare() && (matches!(self.away, Away::These(_)) || !self.ended.is_empty())
    }
}

impl Zoned {
    /// Layers of the level were unloaded: of their objects, those that ended in
    /// this zone come back. Returns those that are in another zone now, or ended
    /// there: they do not, and `unloaded` does not have them any more.
    pub(super) fn forget_ended(&mut self, unloaded: &mut Unloaded) -> Vec<String> {
        let went = |id: &String| self.level.contains(id) && !self.ended.contains(id);
        let missing = std::mem::take(&mut unloaded.missing).into_iter();
        let went: Vec<String> = missing.filter(went).collect();
        for id in &went {
            unloaded.objects.remove(id);
        }
        let back = |id: &String| unloaded.objects.contains(id);
        let ended = self.ended.iter().filter(|id| back(id)).cloned();
        let ended: Vec<String> = ended.collect();
        self.ended.retain(|id| !back(id));
        self.just_ended.retain(|id| !back(id));
        self.told_of_ended.retain(|id| !back(id));
        self.ended_went.extend(ended);
        went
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
        let moves = Moves::new(&map, me, kept, life)?;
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
            looked_over: Instant::now(),
            looked_at_all: false,
            full: BTreeSet::new(),
            held_back: false,
            level: HashSet::new(),
            folders: Folders::default(),
            leads: Vec::new(),
            ended: ended.unwrap_or_default(),
            just_ended: Vec::new(),
            ended_went: Vec::new(),
            early: Vec::new(),
            arrivals: Arrivals::default(),
            away: Away::Unknown,
            found: None,
            left_something: None,
            told_of_ended: Vec::new(),
            shared: Shared::default(),
            frames: Frames::new(life),
            logs: Logs::default(),
            finding: Finding::default(),
            error: None,
        });
        Ok(())
    }

    /// The borders are those of `map` now, which is of the same world. What is
    /// outside goes on with the next cuts.
    pub(crate) fn set_zone_map(&mut self, map: &Arc<ZoneMap>) {
        let Some(zoned) = &mut self.zoned else {
            return;
        };
        zoned.early.extend(zoned.moves.set_map(map));
        zoned.map = Arc::clone(map);
        zoned.looked_at_all = false;
        zoned.look_again();
        let Some(driver) = &self.scripts else {
            return;
        };
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        driver.set_zone_map(Arc::clone(map));
        if let Some(net) = &mut self.net {
            let mut store = self.scene_store.write_traced();
            net.set_zone_map(map, &mut store.world, &mut driver);
        }
    }

    /// Whether the world is divided, and this server has a part.
    pub(super) fn zone_of_level(&self) -> Option<(Arc<ZoneMap>, Zone)> {
        let zoned = self.zoned.as_ref()?;
        Some((Arc::clone(&zoned.map), zoned.me))
    }

    /// A level is on its way, which is divided like this.
    pub(super) fn take_zone_of_level(&mut self, part: Part) {
        if let Some(zoned) = &mut self.zoned {
            (zoned.level, zoned.folders) = (part.shared_out, part.folders);
            zoned.leads = part.leads;
        }
    }

    /// The folders of the level in which things of several zones may be; `None`
    /// when the world is not in zones.
    pub(crate) fn folders_of_zones(&self) -> Option<&Folders> {
        Some(&self.zoned.as_ref()?.folders)
    }

    /// Whether `stable_id` is a frame of the map, which every zone has in its
    /// level.
    pub(crate) fn is_frame_of_zones(&self, stable_id: &str) -> bool {
        let map = self.zoned.as_ref().map(|zoned| &zoned.map);
        map.is_some_and(|map| map.frames().iter().any(|frame| frame.id() == stable_id))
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
            zoned.frames.level_begins();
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
        let bare = zoned.is_bare();
        // A planet may come to what does not move.
        let may_change = !zoned.map.frames().is_empty() || zoned.held_back;
        let again = may_change && zoned.looked_over.elapsed() >= LOOK_OVER;
        let mut look = Look::new(zoned, self.net.as_deref(), world, tracker);
        // What stayed did not move since, so only a look at everything finds it.
        let has_room = zoned.held_back && look.full != zoned.full;
        let all = !zoned.looked_at_all || again || has_room;
        look.all = all;
        if let Some(driver) = &self.scripts {
            let driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            for (player, character) in driver.characters() {
                look.at_player(player, character);
            }
            for player in driver.without_character().filter(|_| bare) {
                let first = look.going.entry(FIRST).or_default();
                first.players.push(player);
            }
        }
        if !look.all {
            let recent = tracker.recent.iter();
            let recent = recent.flat_map(|r| [&r.moved, &r.appeared, &r.reparented]);
            recent.flatten().for_each(|object| look.at_thing(*object));
        } else {
            let all = world.children_of(None);
            all.into_iter().for_each(|object| look.at_thing(object));
        }
        let (going, more) = (look.going, look.room == 0);
        let (full, held_back) = (look.full, look.held_back);
        if all {
            zoned.looked_over = Instant::now();
        }
        zoned.held_back = held_back || (zoned.held_back && !all);
        zoned.note_full(full);
        // One that gives up all it has finds out when that is done.
        zoned.looked_at_all = !more && !bare;
        zoned.found = Some(!going.is_empty() || zoned.held_back);
        going
    }

    /// Of a zone that gives up all it has: whether to ask the store who is away.
    /// `due`: a cut comes that has whoever left since.
    pub(super) fn asks_who_is_away(&mut self, due: bool) -> Option<HashSet<String>> {
        let zoned = self.zoned.as_mut().filter(|zoned| zoned.is_bare())?;
        if due && matches!(zoned.away, Away::Nobody) {
            zoned.away = Away::Unknown;
        }
        if !matches!(zoned.away, Away::Unknown) {
            return None;
        }
        zoned.away = Away::Asked;
        let driver = self.scripts.as_ref();
        let driver = driver.map(|it| it.lock().unwrap_or_else(|p| p.into_inner()));
        let store = self.scene_store.read_traced();
        Some(driver.map_or_else(HashSet::new, |driver| driver.known_here(&store.world)))
    }

    /// These are away; `None`: it is not known.
    pub(super) fn hear_who_is_away(&mut self, away: Option<Vec<(String, SaveData)>>) {
        let Some(zoned) = self.zoned.as_mut().filter(|zoned| zoned.is_bare()) else {
            return;
        };
        zoned.left_something = away.as_ref().map(|away| !away.is_empty());
        zoned.away = match away {
            Some(away) if away.is_empty() => Away::Nobody,
            Some(away) => Away::These(away),
            None => Away::Nobody,
        };
    }

    /// Whether this zone, which is to give up all it has, has nothing any more.
    /// `None`: that is to be found out.
    pub(crate) fn zone_is_empty(&self) -> Option<bool> {
        Some(self.zone_has_only_logs()? && self.first_has_logs())
    }

    /// Whether the store of the first zone has what is in the logs here: nobody
    /// reads the store of a zone that rests.
    pub(super) fn first_has_logs(&self) -> bool {
        let store = self.scene_store.read_traced();
        let zoned = self.zoned.as_ref();
        zoned.is_none_or(|zoned| zoned.logs.are_stored_by_first(&store.world))
    }

    /// The same as [`zone_is_empty`](Self::zone_is_empty), whatever is in the
    /// logs.
    pub(super) fn zone_has_only_logs(&self) -> Option<bool> {
        let zoned = self.zoned.as_ref()?;
        let nothing_else = zoned.ended.is_empty()
            && zoned.ended_went.is_empty()
            && zoned.moves.waiting() == 0
            && zoned.arrivals.is_empty()
            && zoned.is_bare();
        let known_here = || {
            let driver = self.scripts.as_ref();
            let driver = driver.map(|it| it.lock().unwrap_or_else(|p| p.into_inner()));
            let store = self.scene_store.read_traced();
            driver.map_or(0, |driver| driver.known_here(&store.world).len())
        };
        // Nobody else would ask for it any more.
        let layer_waits = || layers::is_any_waiting(&self.scene_store.read_traced().world);
        match (zoned.found, zoned.left_something) {
            (Some(true), _) | (_, Some(true)) => Some(false),
            (None, _) | (_, None) => None,
            _ => Some(nothing_else && known_here() == 0 && !layer_waits()),
        }
    }

    /// Find out again whether the zone [is empty](Self::zone_is_empty).
    pub(crate) fn look_whether_zone_is_empty(&mut self) {
        if let Some(zoned) = &mut self.zoned {
            zoned.look_again();
        }
    }

    /// The objects of the level that ended in other zones, for the players.
    pub(crate) fn take_told_of_ended(&mut self) -> Vec<String> {
        let zoned = self.zoned.as_mut();
        zoned.map_or_else(Vec::new, |zoned| std::mem::take(&mut zoned.told_of_ended))
    }

    /// Take what is `leaving` out of the world: the cut that is made now is of
    /// the world without it. Returns the players among them, by who they are.
    pub(super) fn depart(&mut self, leaving: BTreeMap<Zone, Going>) -> Vec<String> {
        let (Some(zoned), Some(driver)) = (&mut self.zoned, &self.scripts) else {
            return Vec::new();
        };
        let mut players = Vec::new();
        let mut report = DriverReport::default();
        let mut leaving = leaving;
        if zoned.has_more_to_give() {
            leaving.entry(FIRST).or_default();
        }
        for (to, going) in leaving {
            let mut bundle = {
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                let mut store = self.scene_store.write_traced();
                driver.send_away(&mut store.world, &going, &mut report)
            };
            if to == FIRST && zoned.is_bare() {
                let store = self.scene_store.read_traced();
                let driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                zoned.give_rest(&driver.known_here(&store.world), &mut bundle);
            }
            if bundle.is_empty() {
                continue;
            }
            if let Some(streaming) = &mut self.levels.streaming {
                // Now, and not when a layer is next unloaded: one that is on its
                // way out would bring them back before.
                let went = bundle.players.values().chain([&bundle.things]);
                let went = went.flat_map(|save| save.objects.keys());
                let went = went.filter(|id| zoned.level.contains(*id));
                went.for_each(|id| streaming.went_elsewhere(id.clone()));
            }
            tracing::debug!(
                to = zoned.map.name(to),
                players = bundle.players.len(),
                objects = bundle.things.objects.len(),
                "Goes to another zone"
            );
            for player in bundle.players.keys() {
                zoned.finding.saw(player);
                players.push(player.clone());
            }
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
        zoned.logs.cut();
        // Who is still in another zone went there as of now.
        let found = zoned.finding.take_found();
        Some(MovesCut {
            went: went.iter().cloned().chain(found).collect(),
            ended: std::mem::take(&mut zoned.just_ended),
            ended_went: std::mem::take(&mut zoned.ended_went),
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
        let Some(level) = self
            .levels
            .current_level()
            .filter(|_| zoned.error.is_none())
        else {
            return;
        };
        let others_began = zoned.moves.others_began();
        let mut parcels = Vec::new();
        let early = std::mem::take(&mut zoned.early);
        let heard = zoned.wire.listen();
        let store = self.scene_store.read_traced();
        let Zoned {
            me, shared, wire, ..
        } = &mut *zoned;
        shared.tell(*me, &store.world, |zone, word| wire.say(zone, word));
        let mut hears = zoned.logs.look(&store.world, level, &mut *zoned.wire);
        for (zone, heard) in early.into_iter().chain(heard) {
            if matches!(heard, Heard::Met | Heard::Lost) {
                // They are sent again.
                zoned.arrivals.forget(zone);
            }
            match &heard {
                Heard::Met => {}
                Heard::Lost => {
                    zoned.shared.lost(zone, &store.world);
                    hears.lost(zone);
                }
                Heard::Word(word) => {
                    if matches!(word, Word::Hello { .. }) {
                        zoned.frames.met(zone);
                        hears.met(zone, &mut *zoned.wire);
                    }
                    let say = |zone, word| zoned.wire.say(zone, word);
                    zoned.shared.hear(zone, word, &store.world, say);
                }
            }
            match heard {
                Heard::Met => {
                    zoned.finding.met(zone);
                    if let Some(hello) = zoned.moves.met(zone) {
                        zoned.wire.say(zone, hello);
                    }
                }
                Heard::Lost => {
                    zoned.frames.lost(zone);
                    zoned.finding.lost(zone);
                    zoned.moves.lost(zone);
                }
                Heard::Word(Word::Frames(said)) => zoned.frames.hear(zone, said),
                Heard::Word(Word::Search(ask)) => zoned.finding.hear(zone, ask),
                Heard::Word(Word::Log(says)) => hears.hear(zone, says, &mut *zoned.wire),
                Heard::Word(word @ Word::Parcel { .. }) => zoned.arrivals.came(zone, word),
                Heard::Word(word) => {
                    if let Err(error) = zoned.moves.hear(zone, word) {
                        zoned.error = Some(error);
                    }
                }
            }
        }
        hears.hear_gateways(&mut *zoned.wire);
        drop(store);
        zoned.logs.take_in(&self.scene_store);
        let logs = &zoned.logs;
        for (zone, word) in zoned.arrivals.take(logs.now(), || logs.is_behind()) {
            match zoned.moves.hear(zone, word) {
                Ok(parcel) => parcels.extend(parcel.map(|(number, parcel)| (zone, number, parcel))),
                Err(error) => zoned.error = Some(error),
            }
        }
        let Zoned { moves, wire, .. } = zoned;
        moves.say(|zone, word| wire.say(zone, word));
        let Some(driver) = &self.scripts else {
            return;
        };
        if zoned.moves.others_began() != others_began {
            zoned.finding.began_anew();
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.other_zone_began();
        }
        let mut report = DriverReport::default();
        if !parcels.is_empty() {
            zoned.look_again();
        }
        let mut unread = BTreeSet::new();
        for (zone, number, parcel) in parcels {
            if unread.contains(&zone) {
                continue;
            }
            let from = zoned.map.name(zone);
            let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            let bundle = unpack::<Bundle>(from, &parcel).map_err(|error| error.to_string());
            let bundle = bundle.and_then(|bundle| driver.can_take_in(&bundle).map(|()| bundle));
            let bundle = match bundle {
                Ok(bundle) => bundle,
                Err(error) => {
                    let message = format!(
                        "What comes from the zone {from} cannot be read, so it stays there and nothing more is taken from it. Start both servers with the same build and content. {error}"
                    );
                    tracing::error!("{message}");
                    report.failures.push(message);
                    zoned.moves.cannot_read(zone, number);
                    unread.insert(zone);
                    continue;
                }
            };
            for player in bundle.players.keys() {
                zoned.finding.saw(player);
            }
            let mut store = self.scene_store.write_traced();
            zoned.just_ended.extend(bundle.ended.iter().cloned());
            zoned.told_of_ended.extend(bundle.ended.iter().cloned());
            zoned.ended.extend(bundle.ended.iter().cloned());
            driver.take_in(&mut store.world, bundle, &mut report);
        }
        self.script_stats.absorb(&report);
        self.advance_frames();
        self.advance_search();
    }

    /// Whether somebody this zone does not know may be in another one.
    pub(super) fn may_have_forgotten(&mut self) -> bool {
        let zoned = self.zoned.as_mut();
        zoned.is_some_and(|zoned| zoned.moves.may_have_forgotten(&zoned.map))
    }

    /// How often another zone began anew, for what the store knows of players
    /// who went there.
    pub(super) fn others_began(&self) -> u64 {
        let zoned = self.zoned.as_ref();
        zoned.map_or(0, |zoned| zoned.moves.others_began())
    }

    /// The zones that have not said they have all that goes there.
    #[cfg(test)]
    pub(crate) fn zones_waited_for(&self) -> Vec<Zone> {
        let zoned = self.zoned.as_ref();
        zoned.map_or_else(Vec::new, |zoned| zoned.moves.waits_for())
    }

    /// Nothing goes to a zone that so many parcels wait for.
    #[cfg(test)]
    pub(crate) fn limit_parcels(&mut self, most: usize) {
        if let Some(zoned) = &mut self.zoned {
            zoned.moves.most_parcels = most;
        }
    }

    /// How many parcels are on their way from here.
    #[cfg(test)]
    pub(crate) fn parcels_waiting(&self) -> usize {
        self.zoned.as_ref().map_or(0, |zoned| zoned.moves.waiting())
    }
}
