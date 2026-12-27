//! What two servers of one world tell each other of the objects near the edge
//! between them, so that each has copies of what stands just across it
//! (`scripting::driver::copies`).
//!
//! An object that comes within the map's `border` of another zone is told of
//! to that zone whole, with all that is under it; then where it goes, and what
//! it says to players near it. Only objects that players see have copies.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use bincode::{Decode, Encode};
use engine_backend::scene::SceneWorldExt;
use pulsar_class::replication::Copied;
use pulsar_scene_model::hierarchy_transform::world_transform_of;
use pulsar_scene_model::motion::Mirrored;
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, SharedCell, World};

use super::fields;
use super::orders::{Said, To};
use super::{lanes_of, transform_of, Lanes};
use crate::clock::Instant;
use crate::save::format::SaveData;
use crate::save::keep::{pack, unpack};
use crate::scripting::{ArrivedCall, Caller, ScriptDriver};
use crate::zones::folders::Folders;
use crate::zones::{Zone, ZoneMap};

/// How much further than the border an object goes before it is not told of
/// any more, in metres.
const SLACK: f64 = 4.0;
/// How long a call waits for an object that is between two zones.
const PATIENCE: Duration = Duration::from_secs(2);
/// Calls that wait, at most.
const MAX_WAITING: usize = 1024;
/// How often a call is passed on to where its object went.
const MOST_HOPS: u8 = 4;

/// What one zone says to another of its side of the edge. Objects are known by
/// numbers of the zone that has them.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) enum Near {
    /// Nothing that was said before holds.
    Begin,
    /// This side knows nothing: begin again.
    Again,
    News(NearNews),
    Call(CallAcross),
}

#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct NearNews {
    gone: Vec<u64>,
    made: Vec<NearTree>,
    places: Vec<(u64, Lanes)>,
    /// The object, the field ([`Said::field`]) and what it is now.
    values: Vec<(u64, u16, Vec<u8>)>,
}

/// An object under nothing but [`Folders`], with all that is under it.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
struct NearTree {
    root: u64,
    /// The numbers of its objects, by their ids.
    objects: Vec<(u64, String)>,
    /// A packed [`SaveData`].
    save: Vec<u8>,
}

/// A call of an event of an object that another zone has.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct CallAcross {
    pub id: String,
    /// The function's place in `Module::remote`.
    pub function: u16,
    pub args: Vec<u8>,
    hops: u8,
}

/// An object under nothing but [`Folders`] that a neighbour was told of.
struct Told {
    objects: Vec<Entity>,
    places: HashMap<Entity, Lanes>,
}

/// A tree of a neighbour's.
struct Theirs {
    /// What it is made of, until it is here.
    waits: Option<NearTree>,
    objects: HashMap<u64, Entity>,
    /// What was said since it was made, until it is here.
    places: HashMap<u64, Lanes>,
    values: BTreeMap<(u64, u16), Vec<u8>>,
}

#[derive(Default)]
struct Neighbour {
    /// It is there, and hears.
    met: bool,
    /// It was told that what was said before is over.
    began: bool,
    told: HashMap<Entity, Told>,
    /// Whether it said so.
    begins: bool,
    /// Its objects, by the number of the one that all of a tree are under.
    theirs: HashMap<u64, Theirs>,
    /// The tree each of its numbers is in.
    root_of: HashMap<u64, u64>,
}

/// A zone's side of all its edges; see the module doc.
pub(super) struct Across {
    map: Arc<ZoneMap>,
    me: Zone,
    /// What of the level stays in every zone, whatever goes out of it.
    folders: Folders,
    /// The zones whose servers are there, wherever their ground is.
    present: BTreeSet<Zone>,
    /// The zones whose ground is within the border.
    neighbours: BTreeMap<Zone, Neighbour>,
    /// Calls whose object is nowhere now.
    late: Vec<(Instant, CallAcross)>,
}

/// What an object that players see is, for [`Across::tell`].
pub(super) struct Shown<'s> {
    pub world: &'s World,
    pub driver: &'s ScriptDriver,
    /// The objects that players near them see, each with its number.
    pub objects: &'s HashMap<Entity, u32>,
    /// What they said since the last time.
    pub values: &'s [Said],
}

impl Across {
    pub fn new(map: Arc<ZoneMap>, me: Zone) -> Self {
        let near = near(&map, me);
        let neighbours = near.map(|zone| (zone, Neighbour::default())).collect();
        Self {
            map,
            me,
            folders: Folders::default(),
            present: BTreeSet::new(),
            neighbours,
            late: Vec::new(),
        }
    }

    /// The borders are those of `map` now. Returns what to say.
    pub fn set_map(
        &mut self,
        map: Arc<ZoneMap>,
        world: &mut World,
        driver: &mut ScriptDriver,
    ) -> Vec<(Zone, Near)> {
        let near: BTreeSet<Zone> = near(&map, self.me).collect();
        self.neighbours.retain(|zone, neighbour| {
            let stays = near.contains(zone);
            if !stays {
                neighbour.forget_all(world, driver);
            }
            stays
        });
        let mut says = Vec::new();
        for zone in near {
            if self.neighbours.contains_key(&zone) {
                continue;
            }
            let met = self.present.contains(&zone);
            let neighbour = Neighbour {
                met,
                ..Neighbour::default()
            };
            self.neighbours.insert(zone, neighbour);
            // It may have begun before this side heard of it.
            if met {
                says.push((zone, Near::Again));
            }
        }
        self.map = map;
        says
    }

    /// The server of `zone` is there, and knows nothing.
    pub fn met(&mut self, zone: Zone) {
        self.present.insert(zone);
        if let Some(neighbour) = self.neighbours.get_mut(&zone) {
            neighbour.told.clear();
            (neighbour.met, neighbour.began, neighbour.begins) = (true, false, false);
        }
    }

    /// The server of `zone` is gone. What it had stands where it stood.
    pub fn lost(&mut self, zone: Zone) {
        self.present.remove(&zone);
        if let Some(neighbour) = self.neighbours.get_mut(&zone) {
            (neighbour.met, neighbour.begins) = (false, false);
        }
    }

    /// Another level begins, with these folders.
    pub fn start_over(&mut self, folders: Folders) {
        self.folders = folders;
        for neighbour in self.neighbours.values_mut() {
            neighbour.told.clear();
            neighbour.began = false;
        }
    }

    // ---- what is told ----

    /// What to say to the neighbours of what is `shown` here.
    pub fn tell(&mut self, shown: &Shown<'_>) -> Vec<(Zone, Near)> {
        let mut says = Vec::new();
        if !self.neighbours.values().any(|neighbour| neighbour.met) {
            return says;
        }
        profiling::profile_scope!("Net::tell_neighbours");
        let roots: HashMap<Entity, [f64; 3]> = shown
            .objects
            .keys()
            .filter_map(|object| {
                let root = self.folders.top_of(shown.world, *object);
                Some((root, place_of(shown.world, root)?))
            })
            .collect();
        let reach = self.map.border();
        for (zone, neighbour) in &mut self.neighbours {
            if !neighbour.met {
                continue;
            }
            if !std::mem::replace(&mut neighbour.began, true) {
                says.push((*zone, Near::Begin));
            }
            let area = self.map.area(*zone);
            let news = neighbour.tell(shown, &roots, |place| area.distance(place) - reach);
            if news != NearNews::default() {
                says.push((*zone, Near::News(news)));
            }
        }
        says
    }

    /// Whose copy `object` is, for a call of it: where to say it.
    pub fn call(
        &self,
        id: &str,
        function: u16,
        args: Vec<u8>,
        object: Entity,
    ) -> Option<(Zone, Near)> {
        let call = CallAcross {
            id: id.to_owned(),
            function,
            args,
            hops: 0,
        };
        Some((self.whose(object)?, Near::Call(call)))
    }

    fn whose(&self, object: Entity) -> Option<Zone> {
        let has = |neighbour: &Neighbour| {
            let mut trees = neighbour.theirs.values();
            trees.any(|tree| tree.objects.values().any(|copy| *copy == object))
        };
        let mut all = self.neighbours.iter();
        all.find(|(_, neighbour)| has(neighbour))
            .map(|(zone, _)| *zone)
    }

    // ---- what is heard ----

    /// Take what the server of `zone` says. `seconds` are between two sends.
    pub fn hear(
        &mut self,
        zone: Zone,
        says: Near,
        (world, driver): (&mut World, &mut ScriptDriver),
        seconds: f32,
    ) {
        if let Near::Call(call) = says {
            if self.late.len() < MAX_WAITING {
                self.late.push((Instant::now(), call));
            }
            return;
        }
        let Some(neighbour) = self.neighbours.get_mut(&zone) else {
            return;
        };
        match says {
            Near::Begin => {
                neighbour.begins = true;
                neighbour.forget_all(world, driver);
            }
            Near::Again => {
                neighbour.told.clear();
                neighbour.began = false;
            }
            // Of a conversation that ended.
            Near::News(_) if !neighbour.begins => {}
            Near::News(news) => neighbour.hear(news, world, driver, seconds),
            Near::Call(_) => {}
        }
    }

    /// Put in what waited for its place, and make the calls that came. Returns
    /// those to pass on.
    pub fn settle(&mut self, world: &mut World, driver: &mut ScriptDriver) -> Vec<(Zone, Near)> {
        for (zone, neighbour) in &mut self.neighbours {
            neighbour.settle(self.map.name(*zone), world, driver);
        }
        let mut says = Vec::new();
        for (since, mut call) in std::mem::take(&mut self.late) {
            let object = world.entity_for(&call.id);
            let copied = object.is_some_and(|object| world.get::<Copied>(object).is_some());
            match object {
                Some(entity) if !copied => driver.hear_call(ArrivedCall {
                    entity,
                    function: call.function,
                    args: call.args,
                    from: Caller::Zone,
                }),
                Some(copy) if call.hops < MOST_HOPS => {
                    call.hops += 1;
                    says.extend(self.whose(copy).map(|zone| (zone, Near::Call(call))));
                }
                _ if since.elapsed() < PATIENCE => self.late.push((since, call)),
                _ => tracing::warn!(object = %call.id, "Not called: no server has the object"),
            }
        }
        says
    }

    /// Whether [`settle`](Self::settle) has anything to do.
    pub fn is_settled(&self) -> bool {
        let mut trees = self.neighbours.values().flat_map(|n| n.theirs.values());
        self.late.is_empty() && trees.all(|tree| tree.waits.is_none())
    }
}

/// The zones whose ground is near that of `me`.
fn near(map: &ZoneMap, me: Zone) -> impl Iterator<Item = Zone> + '_ {
    let reach = map.border() + SLACK;
    let gap = move |zone: Zone| map.area(me).gap(&map.area(zone));
    map.zones()
        .filter(move |zone| *zone != me && gap(*zone) <= reach)
}

fn place_of(world: &World, object: Entity) -> Option<[f64; 3]> {
    Some(world_transform_of(world, object)?.position)
}

impl Neighbour {
    /// `beyond` says how much further than the border a place is.
    fn tell(
        &mut self,
        shown: &Shown<'_>,
        roots: &HashMap<Entity, [f64; 3]>,
        beyond: impl Fn([f64; 3]) -> f64,
    ) -> NearNews {
        let world = shown.world;
        let mut news = NearNews::default();
        let tree_of = |root: Entity| {
            let mut tree = vec![root];
            tree.extend(world.descendants_of(Some(root)));
            tree
        };
        self.told.retain(|root, told| {
            let near = roots.get(root).is_some_and(|place| beyond(*place) <= SLACK);
            // One that got or lost a part is made again.
            let stays = near && tree_of(*root) == told.objects;
            if !stays {
                news.gone.push(root.bits());
            }
            stays
        });
        // What is said of those that are new is in them already.
        let mut said: HashMap<u32, Entity> = HashMap::new();
        for told in self.told.values_mut() {
            for object in &told.objects {
                let Some(number) = shown.objects.get(object) else {
                    continue;
                };
                said.insert(*number, *object);
                let Some(lanes) = world.get::<Transform>(*object) else {
                    continue;
                };
                let lanes = lanes_of(&SharedCell::load(lanes));
                if told.places.insert(*object, lanes) != Some(lanes) {
                    news.places.push((object.bits(), lanes));
                }
            }
        }
        for value in shown.values {
            let object = said.get(&value.net);
            // Where it is was said above; the others are a player's alone.
            let Some(object) = object.filter(|_| value.field != fields::PLACE) else {
                continue;
            };
            if !matches!(value.to, To::Player(_)) {
                let value = (object.bits(), value.field, value.bytes.clone());
                news.values.push(value);
            }
        }
        for (root, place) in roots {
            if self.told.contains_key(root) || beyond(*place) > 0.0 {
                continue;
            }
            let objects = tree_of(*root);
            if !shown.driver.have_scripts(world, &objects) {
                continue;
            }
            if let Some(tree) = whole(shown, &objects) {
                news.made.push(tree);
                let places = HashMap::new();
                self.told.insert(*root, Told { objects, places });
            }
        }
        news
    }

    fn hear(&mut self, news: NearNews, world: &mut World, driver: &mut ScriptDriver, seconds: f32) {
        for root in news.gone {
            self.forget(root, world, driver);
        }
        for tree in news.made {
            self.forget(tree.root, world, driver);
            let numbers = tree.objects.iter().map(|(number, _)| (*number, tree.root));
            self.root_of.extend(numbers);
            let theirs = Theirs {
                objects: HashMap::new(),
                places: HashMap::new(),
                values: BTreeMap::new(),
                waits: None,
            };
            let root = tree.root;
            let waits = Some(tree);
            self.theirs.insert(root, Theirs { waits, ..theirs });
        }
        let mut went: HashMap<Entity, [f32; 3]> = HashMap::new();
        for (number, lanes) in news.places {
            let Some(tree) = self.tree_of(number) else {
                continue;
            };
            match tree.objects.get(&number) {
                Some(object) => {
                    went.insert(*object, put_at(world, *object, &lanes));
                }
                None => {
                    tree.places.insert(number, lanes);
                }
            }
        }
        for tree in self.theirs.values() {
            for object in tree.objects.values() {
                let by = went.get(object).copied().unwrap_or_default();
                let before = world.get::<Mirrored>(*object).copied();
                let Some(before) = before else {
                    continue;
                };
                let mut now = before;
                now.moved(by, seconds);
                if now != before {
                    world.insert(*object, now);
                }
            }
        }
        for (number, field, bytes) in news.values {
            let Some(tree) = self.tree_of(number) else {
                continue;
            };
            match tree.objects.get(&number) {
                Some(object) => write(world, driver, *object, field, bytes),
                None => {
                    tree.values.insert((number, field), bytes);
                }
            }
        }
    }

    fn tree_of(&mut self, number: u64) -> Option<&mut Theirs> {
        self.theirs.get_mut(self.root_of.get(&number)?)
    }

    /// The tree `root` is not there any more.
    fn forget(&mut self, root: u64, world: &mut World, driver: &mut ScriptDriver) {
        let Some(tree) = self.theirs.remove(&root) else {
            return;
        };
        let waits = tree.waits.iter().flat_map(|made| &made.objects);
        for number in tree.objects.keys().chain(waits.map(|(number, _)| number)) {
            self.root_of.remove(number);
        }
        if let Some(object) = tree.objects.get(&root) {
            driver.drop_copy(world, *object);
        }
    }

    fn forget_all(&mut self, world: &mut World, driver: &mut ScriptDriver) {
        for root in self.theirs.keys().copied().collect::<Vec<_>>() {
            self.forget(root, world, driver);
        }
    }

    /// Put in the trees whose place is free: an object that came from here, or
    /// goes there, is in both until this side let go of it.
    fn settle(&mut self, zone: &str, world: &mut World, driver: &mut ScriptDriver) {
        for tree in self.theirs.values_mut() {
            let Some(made) = &tree.waits else {
                continue;
            };
            let is_here = |id: &str| {
                let object = world.entity_for(id);
                object.is_some_and(|object| world.get::<Copied>(object).is_none())
            };
            if made.objects.iter().any(|(_, id)| is_here(id)) {
                continue;
            }
            let Some(made) = tree.waits.take() else {
                continue;
            };
            let save: SaveData = match unpack(zone, &made.save) {
                Ok(save) => save,
                Err(error) => {
                    tracing::error!(zone, "Unreadable object across the edge: {error}");
                    continue;
                }
            };
            if !driver.put_copies(world, save) {
                continue;
            }
            let objects = made.objects.iter();
            tree.objects = objects
                .filter_map(|(number, id)| Some((*number, world.entity_for(id)?)))
                .collect();
            for (number, lanes) in std::mem::take(&mut tree.places) {
                if let Some(object) = tree.objects.get(&number) {
                    put_at(world, *object, &lanes);
                }
            }
            for ((number, field), bytes) in std::mem::take(&mut tree.values) {
                if let Some(object) = tree.objects.get(&number) {
                    write(world, driver, *object, field, bytes);
                }
            }
        }
    }
}

/// `objects`, the first of which the others are under, as they are now.
fn whole(shown: &Shown<'_>, objects: &[Entity]) -> Option<NearTree> {
    let among: HashSet<Entity> = objects.iter().copied().collect();
    let save = shown.driver.capture_for_copies(shown.world, &among);
    let root = *objects.first()?;
    // One that is not saved has no copy: nothing says what it is made of.
    save.objects.get(shown.world.stable_id_of(root)?)?;
    let numbered = objects.iter().filter_map(|object| {
        let id = shown.world.stable_id_of(*object)?;
        Some((object.bits(), id.to_owned()))
    });
    let save = match serde_json::to_vec(&save) {
        Ok(json) => pack(json),
        Err(error) => {
            tracing::error!("An object near the edge is not told of: {error}");
            return None;
        }
    };
    Some(NearTree {
        root: root.bits(),
        objects: numbered.collect(),
        save,
    })
}

/// Put `object` where `lanes` say. Returns how far it went.
fn put_at(world: &mut World, object: Entity, lanes: &Lanes) -> [f32; 3] {
    let Some(mut transform) = world.get_mut::<Transform>(object) else {
        return [0.0; 3];
    };
    let before = transform.load().position;
    *transform.get_mut() = transform_of(lanes);
    std::array::from_fn(|axis| (lanes[axis] - before[axis]) as f32)
}

fn write(world: &mut World, driver: &mut ScriptDriver, object: Entity, field: u16, bytes: Vec<u8>) {
    if fields::is_property(field) {
        fields::write_property(world, object, field, &bytes);
    } else {
        driver.hear(object, field, bytes.into());
    }
}
