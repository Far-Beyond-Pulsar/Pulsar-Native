//! What changed since the last cut of a world that is kept, and nothing else.
//!
//! A saved game clones every object that is not as its level has it. On a
//! server that runs for weeks that is more every day, and the players alone
//! would stop a tick for longer than it may take. So the store's thread has a
//! copy of what was cloned before ([`Capture`]), and a cut clones only what
//! was written since: of an object that moved, where it is. [`News`] is that,
//! and [`Capture::hear`] brings the copy up to date.
//!
//! An object is cloned **whole** when the copy cannot have the rest of it: it
//! is new, another's now, or made from something else. The first cut of a
//! level is whole, and so is one after something that touches objects without
//! writing them (a journal that ran over, a sublevel or a part of the level
//! that came or went).

use std::collections::{BTreeMap, HashMap, HashSet};

use engine_backend::scene::level_streaming::ChangedPart;
use engine_backend::scene::{attachments, SceneWorldExt, Transform, Visibility};
use pulsar_class::replication::PlayerId;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::pulsar_scene_model::attachments::ComponentMeta;

use super::capture::{
    capture_component, capture_object, capture_parent, component_keys, generated_by, kept_here,
    Capture, CapturedObject, Savable, Touched,
};
use super::format::TransformState;
use super::sublevels::Shown;
use super::track::{ChangeTracker, Recent};

/// Whose an object is that is not the level's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    /// The session's own (the game instance).
    Session,
    Player(PlayerId),
    /// A player's who has no record to be written: their scripts have not begun
    /// and they are as they left, or nobody can tell who they are.
    Unrecorded,
}

/// Whose the objects are that are not the level's.
#[derive(Default)]
pub(crate) struct Places {
    pub of: HashMap<Entity, Place>,
    /// The players among them, by who they are.
    pub players: BTreeMap<PlayerId, String>,
}

/// The changes one cut hands over.
#[derive(Default)]
pub(crate) struct News {
    /// All there is: forget what was before.
    pub whole: bool,
    /// Of the level: `gone` are objects that are not in it any more, `objects`
    /// the changed ones. Each of `players` has the same of a player; one who is
    /// not named is not here. The rest is as in any capture.
    pub capture: Capture,
    pub forgotten: Vec<Forgotten>,
}

/// An object that is there and not saved.
pub(crate) struct Forgotten {
    id: String,
    /// The player it is with; `None`: the level.
    who: Option<String>,
    /// It is the one the level brought: a load has it, as the level has it.
    /// Any other of its id is gone then.
    is_original: bool,
}

/// What the last cut handed over, by object.
#[derive(Default)]
pub(crate) struct LastCut {
    /// Set once the news are complete.
    pub places: HashMap<Entity, Place>,
    /// The ids of the objects the copy has.
    names: HashMap<Entity, String>,
    /// What class instances generated, by the id of theirs: also when that one
    /// is gone, for it may come back.
    generated: HashMap<String, Vec<Entity>>,
    /// The ids of those class instances, which are asked for when they died.
    roots: HashMap<Entity, String>,
    shown: Shown,
    cuts: u64,
}

impl LastCut {
    /// The copy has `object`, whose id is `id`.
    fn insert(&mut self, world: &World, object: Entity, id: &str) {
        self.names.insert(object, id.to_owned());
        let Some((root, _)) = id.rsplit_once('#') else {
            return;
        };
        if let Some(entity) = world.entity_for(root) {
            self.roots.insert(entity, root.to_owned());
        }
        let made = self.generated.entry(root.to_owned()).or_default();
        if !made.contains(&object) {
            made.push(object);
        }
    }

    /// What the class instance `object` generated, wherever it is now.
    fn made_by(&self, world: &World, object: Entity) -> impl Iterator<Item = Entity> + '_ {
        let root = self.roots.get(&object).map(String::as_str);
        let root = root.or_else(|| world.stable_id_of(object));
        let made = root.and_then(|root| self.generated.get(root));
        made.into_iter().flatten().copied()
    }

    fn forget_the_dead(&mut self, world: &World) {
        self.roots.retain(|root, _| world.is_alive(*root));
        self.generated.retain(|_, made| {
            made.retain(|object| world.is_alive(*object));
            !made.is_empty()
        });
    }
}

/// What of an object is to be cloned.
struct Scan<'w> {
    world: &'w World,
    tracker: &'w ChangeTracker,
    recent: Recent,
    places: &'w Places,
    savable: Savable<'w>,
    last: LastCut,
    news: News,
    /// To be cloned whole.
    whole: HashSet<Entity>,
}

/// What changed in `world` since `last`, which becomes this cut. The scripts
/// are the driver's to add.
pub(crate) fn gather(
    world: &World,
    tracker: &mut ChangeTracker,
    places: &Places,
    last: &mut LastCut,
) -> News {
    profiling::profile_scope!("save::gather_news");
    let recent = tracker.recent.replace(Recent::default());
    let recent = recent.unwrap_or(Recent {
        incomplete: true,
        ..Recent::default()
    });
    let before = std::mem::take(last);
    let cuts = before.cuts + 1;
    let shown = Shown::in_world(world);
    let whole = recent.incomplete || shown != before.shown;
    let mut scan = Scan {
        world,
        tracker,
        recent,
        places,
        savable: Savable::new(world, HashSet::new()),
        last: if whole { LastCut::default() } else { before },
        news: News {
            whole,
            ..News::default()
        },
        whole: HashSet::new(),
    };
    let here = places.players.values();
    scan.news.capture.players = here.map(|who| (who.clone(), Capture::default())).collect();
    // First: whoever has the dead object's name still knows it.
    scan.follow_deaths();
    scan.follow_places();
    let changed = if whole {
        scan.everything()
    } else {
        scan.changed()
    };
    for object in changed {
        scan.clone_object(object);
    }
    let Scan {
        last: now, news, ..
    } = scan;
    *last = LastCut {
        shown: shown.clone(),
        cuts,
        ..now
    };
    // Not before their deaths were followed.
    if cuts.is_multiple_of(64) {
        tracker.forget_the_dead(world);
        last.forget_the_dead(world);
    }
    News {
        capture: Capture {
            sublevels: shown,
            ..news.capture
        },
        ..news
    }
}

impl Scan<'_> {
    /// What the player at `place`, or the level, has.
    fn part(&mut self, place: Option<Place>) -> Option<&mut Capture> {
        match place {
            None => Some(&mut self.news.capture),
            Some(Place::Player(player)) => {
                let who = self.places.players.get(&player)?;
                self.news.capture.players.get_mut(who)
            }
            Some(Place::Session | Place::Unrecorded) => None,
        }
    }

    /// `object` is not at `place` any more.
    fn left(&mut self, object: Entity, place: Option<Place>) {
        let known = self.last.names.remove(&object);
        let of_the_level = || self.tracker.level.get(&object).cloned();
        let id = known.or_else(|| of_the_level().filter(|_| place.is_none()));
        if let (Some(id), Some(part)) = (id, self.part(place)) {
            part.gone.insert(id);
        }
    }

    /// The objects that went to a player, came from one, or changed hands.
    fn follow_places(&mut self) {
        let places = self.places;
        let mut went = Vec::new();
        for (object, now) in &places.of {
            let before = self.last.places.get(object).copied();
            if before != Some(*now) {
                went.push((*object, before));
            }
        }
        for (object, before) in &self.last.places {
            if !places.of.contains_key(object) {
                went.push((*object, Some(*before)));
            }
        }
        for (object, before) in went {
            self.left(object, before);
            self.whole.insert(object);
            // What its class made is on its own without it, and not with it.
            self.whole.extend(self.last.made_by(self.world, object));
        }
    }

    fn follow_deaths(&mut self) {
        if self.news.whole {
            let gone = &mut self.news.capture.gone;
            for (object, id) in &self.tracker.level {
                let is_back = || {
                    let now = self.world.entity_for(id);
                    now.is_some_and(|now| self.tracker.level.contains_key(&now))
                };
                let taken = self.places.of.contains_key(object);
                if taken || !(self.world.is_alive(*object) || is_back()) {
                    gone.insert(id.clone());
                }
            }
            let before = self.tracker.gone_before.iter();
            let still = before.filter(|id| {
                let now = kept_here(self.world, id);
                now.is_none_or(|object| self.places.of.contains_key(&object))
            });
            gone.extend(still.cloned());
            return;
        }
        for object in std::mem::take(&mut self.recent.died) {
            if self.world.is_alive(object) {
                continue;
            }
            self.left(object, self.last.places.get(&object).copied());
            // What its class made and play took elsewhere is on its own now.
            self.whole.extend(self.last.made_by(self.world, object));
        }
    }

    /// Every object that is not as the level has it, and every player's.
    fn everything(&self) -> HashSet<Entity> {
        let tracker = self.tracker;
        let owners = tracker.written.iter();
        let owners = owners.filter_map(|written| attachments::owner_of(self.world, *written));
        let mut all: HashSet<Entity> = owners.collect();
        for set in [
            &tracker.appeared,
            &tracker.moved,
            &tracker.shown,
            &tracker.reparented,
            &tracker.restructured,
        ] {
            all.extend(set);
        }
        all.extend(self.places.of.keys());
        all
    }

    /// The objects that changed since the last cut.
    fn changed(&mut self) -> HashSet<Entity> {
        let world = self.world;
        let mut all = HashSet::new();
        // What a rule says holds for all that is under its object.
        let mut ruled: Vec<Entity> = Vec::new();
        for written in &self.recent.written {
            let Some(owner) = attachments::owner_of(world, *written) else {
                continue;
            };
            all.insert(owner);
            match world.get::<ComponentMeta>(*written) {
                Some(meta) if meta.class_name == pulsar_class::CLASS_INSTANCE => {
                    self.recent.remade.insert(owner);
                }
                Some(meta) if meta.class_name == pulsar_class::save_rule::SAVE_GAME_COMPONENT => {
                    ruled.push(owner);
                }
                _ => {}
            }
        }
        if self.savable.has_rules() {
            ruled.extend(&self.recent.reparented);
            ruled.extend(&self.recent.restructured);
        }
        for object in ruled {
            if world.is_alive(object) {
                self.whole.insert(object);
                self.whole.extend(world.descendants_of(Some(object)));
            }
        }
        // One that appeared may have been here before, and made something.
        for object in self.recent.remade.iter().chain(&self.recent.appeared) {
            self.whole.insert(*object);
            self.whole.extend(self.last.made_by(world, *object));
        }
        for set in [
            &self.whole,
            &self.recent.moved,
            &self.recent.shown,
            &self.recent.reparented,
            &self.recent.restructured,
        ] {
            all.extend(set);
        }
        all
    }

    fn clone_object(&mut self, object: Entity) {
        let world = self.world;
        if !world.is_alive(object) {
            return;
        }
        let place = self.places.of.get(&object).copied();
        if matches!(place, Some(Place::Session | Place::Unrecorded)) {
            return;
        }
        if !self.savable.is(object) {
            let known = self.last.names.remove(&object);
            // One that came here is not gone either.
            let came = known.is_none() && self.whole.contains(&object);
            let id = known.or_else(|| {
                let id = world.stable_id_of(object).filter(|_| came);
                id.map(str::to_owned)
            });
            if let Some(id) = id {
                let who = match place {
                    Some(Place::Player(player)) => self.places.players.get(&player).cloned(),
                    _ => None,
                };
                self.news.forgotten.push(Forgotten {
                    id,
                    who,
                    is_original: self.tracker.level.contains_key(&object),
                });
            }
            return;
        }
        let known = self.last.names.get(&object);
        let among = |other: Entity| self.places.of.get(&other).copied() == place;
        let captured = match known.filter(|_| !self.whole.contains(&object)) {
            Some(id) => capture_change(world, object, id, &self.recent, &among),
            None => {
                let touched = match place {
                    None => Touched::since_the_level(self.tracker, object, &among),
                    Some(_) => Touched::whole(&among),
                };
                let Some(captured) = capture_object(world, object, &touched) else {
                    return;
                };
                captured
            }
        };
        let id = captured.id.clone();
        let appeared = place.is_some() || self.tracker.appeared.contains(&object);
        if !captured.change {
            self.last.insert(world, object, &id);
        }
        if let Some(part) = self.part(place) {
            if appeared && !captured.change {
                part.appeared.insert(id.clone());
            }
            part.objects.insert(id, captured);
        }
    }
}

/// What was written on `object` since the last cut. The copy has the rest.
fn capture_change(
    world: &World,
    object: Entity,
    id: &str,
    recent: &Recent,
    among: &dyn Fn(Entity) -> bool,
) -> CapturedObject {
    let moved = recent.moved.contains(&object);
    let reparented = recent.reparented.contains(&object);
    let restructured = recent.restructured.contains(&object);
    let transform = (moved || reparented)
        .then(|| world.get::<Transform>(object))
        .flatten();
    let shown = recent.shown.contains(&object);
    let visible = shown.then(|| world.get::<Visibility>(object)).flatten();
    let instances = attachments::instances(world, object);
    let written = instances.iter().any(|it| recent.written.contains(it));
    let mut captured = CapturedObject {
        id: id.to_owned(),
        change: true,
        parent: reparented.then(|| capture_parent(world, object)),
        transform: transform.and_then(|t| TransformState::of(&t.load())),
        visible: visible.map(|visibility| visibility.visible),
        ..CapturedObject::default()
    };
    if !(written || restructured) {
        return captured;
    }
    let slots = pulsar_class::world::is_class_root(world, object)
        || generated_by(world, id).is_some_and(among);
    let keys = component_keys(world, object, slots);
    let components = keys.iter();
    captured.components = components
        .filter(|(instance, _)| restructured || recent.written.contains(instance))
        .filter_map(|(instance, key)| capture_component(world, *instance, key))
        .collect();
    captured.present = restructured.then(|| keys.into_iter().map(|(_, key)| key).collect());
    captured
}

impl CapturedObject {
    /// Take over what `change` has.
    fn hear(&mut self, change: Self) {
        self.parent = change.parent.or(self.parent.take());
        self.transform = change.transform.or(self.transform.take());
        self.visible = change.visible.or(self.visible.take());
        if change.present.is_some() {
            self.present = change.present;
            self.components = change.components;
            return;
        }
        for component in change.components {
            let known = self.components.iter_mut();
            match known
                .into_iter()
                .find(|known| known.key.id == component.key.id)
            {
                Some(known) => *known = component,
                None => self.components.push(component),
            }
        }
    }
}

impl Capture {
    /// Bring this copy up to date with `news`. Returns the objects of the level
    /// that changed, and those that are not in it any more.
    pub(crate) fn hear(&mut self, news: News) -> (HashSet<String>, Vec<String>) {
        if news.whole {
            let mut away = std::mem::take(&mut self.away);
            *self = news.capture;
            away.append(&mut self.away);
            self.away = away;
            // What left the world after play changed it has changed too.
            let out = self.changed_out.iter().flat_map(ChangedPart::objects);
            let out = out.map(|(object, _)| object.id.clone());
            let changed = self.objects.keys().cloned().chain(out).collect();
            return (changed, Vec::new());
        }
        let mut news_of_level = news.capture;
        let players = std::mem::take(&mut news_of_level.players);
        self.players.retain(|who, _| players.contains_key(who));
        for (who, part) in players {
            self.players.entry(who).or_default().hear_objects(part);
        }
        let mut left: Vec<String> = news_of_level.gone.iter().cloned().collect();
        let changed = news_of_level.objects.keys().cloned().collect();
        self.sublevels = std::mem::take(&mut news_of_level.sublevels);
        self.viewed_from = std::mem::take(&mut news_of_level.viewed_from);
        self.layers = std::mem::take(&mut news_of_level.layers);
        self.layers_shared = std::mem::take(&mut news_of_level.layers_shared);
        // Nothing of it is said to have changed: a cut is whole after anything
        // of the level came or went.
        self.changed_out = std::mem::take(&mut news_of_level.changed_out);
        self.away.append(&mut news_of_level.away);
        self.spawn_serial = news_of_level.spawn_serial;
        self.frames = std::mem::take(&mut news_of_level.frames);
        self.rules = news_of_level.rules.clone();
        self.hear_objects(news_of_level);
        for forgotten in news.forgotten {
            let Forgotten {
                id,
                who,
                is_original,
            } = forgotten;
            let part = match &who {
                Some(who) => self.players.get_mut(who),
                None => Some(&mut *self),
            };
            if let Some(part) = part {
                part.objects.remove(&id);
                part.appeared.remove(&id);
                if is_original {
                    part.gone.remove(&id);
                } else {
                    part.gone.insert(id.clone());
                }
            }
            if who.is_none() {
                left.push(id);
            }
        }
        (changed, left)
    }

    fn hear_objects(&mut self, news: Self) {
        for id in news.gone {
            self.objects.remove(&id);
            self.appeared.remove(&id);
            self.gone.insert(id);
        }
        for (id, object) in news.objects {
            self.gone.remove(&id);
            if object.change {
                match self.objects.get_mut(&id) {
                    Some(known) => known.hear(object),
                    None => tracing::error!(%id, "A change of an object nobody told of"),
                }
                continue;
            }
            if object.spawned.is_some() {
                // What its class makes and is not there is found out again.
                let children = format!("{id}#");
                let missing: Vec<String> = (self.gone.range(children.clone()..))
                    .take_while(|gone| gone.starts_with(&children))
                    .cloned()
                    .collect();
                for child in missing {
                    self.gone.remove(&child);
                }
            }
            self.objects.insert(id, object);
        }
        self.appeared.extend(news.appeared);
        self.scripts = news.scripts;
        self.scripts_out = news.scripts_out;
        self.referred = news.referred;
    }
}
