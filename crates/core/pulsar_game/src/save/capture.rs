//! The tick's half of a save: clones of what changed, and nothing else.
//!
//! It runs with the scene read-locked on the tick thread, so it encodes
//! nothing and reads no file: [`super::encode`] does that on a worker.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use engine_backend::scene::frames::{keep_frames, KeptFrames, RigidFrame};
use engine_backend::scene::level_streaming::layers::{LayerSetting, LayersShared};
use engine_backend::scene::level_streaming::ChangedPart;
use engine_backend::scene::{
    attachments, level_instances, sublevel_display, Name, ObjectType, RenderProps, SceneWorldExt,
    Transform, Visibility,
};
use pulsar_class::replication::{Copied, CopyOf};
use pulsar_class::ClassInstance;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{CapturedState, SavedState};
use pulsar_world_registry::pulsar_scene_model::Transient;
use pulsar_world_registry::InstanceValue;

use super::format::{
    ComponentKey, ParentState, RulesState, SaveData, Spawned, SpawnedKind, TransformState,
};
use super::logs::Component;
use super::sublevels::Shown;
use super::track::ChangeTracker;
use crate::roles::RoleEntity;
use crate::scripting::driver::{PlayerSpawn, PossessionAttachment};

/// Everything of a save, before it is compared with the level file.
#[derive(Default)]
pub(crate) struct Capture {
    /// Ids of the level's objects that are gone.
    pub gone: BTreeSet<String>,
    /// Ids of the objects alive that the level did not bring.
    pub appeared: HashSet<String>,
    pub objects: HashMap<String, CapturedObject>,
    /// Objects of the level that play changed and that are not in the world
    /// now: nobody is near them, or their layer is off.
    pub changed_out: Vec<ChangedPart>,
    /// Script variables, by script instance id.
    pub scripts: Vec<(String, CapturedState)>,
    /// The same of the scripts whose objects are out.
    pub scripts_out: Vec<(String, SavedState)>,
    /// The objects those variables refer to.
    pub referred: HashMap<Entity, Referred>,
    /// Where the level is seen from ([`super::format::SaveData::viewed_from`]).
    pub viewed_from: Vec<[f64; 3]>,
    /// The layers play set ([`super::format::SaveData::layers`]).
    pub layers: BTreeMap<String, LayerSetting>,
    /// See [`super::format::SaveData::layers_shared`].
    pub layers_shared: LayersShared,
    /// See [`super::format::SaveData::frames`].
    pub frames: Option<KeptFrames>,
    /// The levels shown inside this one.
    pub sublevels: Shown,
    /// The players on other machines, by who they are.
    pub players: BTreeMap<String, Capture>,
    /// Those who are not here now, as they left.
    pub away: Vec<(String, Arc<SaveData>)>,
    /// Those who go on to another level: nothing of theirs stays in this one.
    pub travelled: Vec<String>,
    /// How many objects play spawned.
    pub spawn_serial: u64,
    /// The checkpoint and the match ([`super::format::SaveData::rules`]).
    pub rules: Option<RulesState>,
}

/// The frames of `world` for a save; `None` when it has none.
pub(crate) fn frames_of(world: &World) -> Option<KeptFrames> {
    let has_frames = world.query::<&RigidFrame>().next().is_some();
    has_frames.then(|| keep_frames(world))
}

impl Capture {
    /// Say nothing of the objects of the level that `is_forgotten` names: they are
    /// as its file has them.
    pub(crate) fn leave_out(&mut self, is_forgotten: impl Fn(&str) -> bool) {
        self.gone.retain(|id| !is_forgotten(id));
        self.objects.retain(|id, _| !is_forgotten(id));
    }
}

/// An object a script variable refers to.
pub(crate) struct Referred {
    pub id: String,
    /// The save holds it, or it is the session's own (the game instance).
    pub kept: bool,
    /// The entity is this component instance of the object `id`.
    pub part: Option<ReferredPart>,
}

/// Which component instance of an object, as a load can find it again.
pub(crate) struct ReferredPart {
    /// The class-prefab slot it was placed from.
    pub slot: Option<String>,
    /// How many instances of its class come before it on the object.
    pub nth: usize,
}

#[derive(Default)]
pub(crate) struct CapturedObject {
    pub id: String,
    /// Only what changed since the last cut (`save::news`), of an object that
    /// was captured before.
    pub change: bool,
    /// The object was made in play, and nothing else makes it again.
    pub spawned: Option<Spawned>,
    /// The class instance its components were built from: its own, or the one
    /// that generated it.
    pub class: Option<ClassInstance>,
    pub parent: Option<ParentState>,
    pub transform: Option<TransformState>,
    /// Its transform has a value that is no number, and is not here.
    pub misplaced: bool,
    pub visible: Option<bool>,
    /// The components written since the level loaded; all of them when the
    /// list itself changed.
    pub components: Vec<CapturedComponent>,
    /// Every component it has, when the list changed.
    pub present: Option<Vec<ComponentKey>>,
}

pub(crate) struct CapturedComponent {
    /// With every way to find it: its slot, its id and its place.
    pub key: ComponentKey,
    pub enabled: bool,
    /// `None`: a component this build cannot decode, which nothing in play
    /// can have changed.
    pub value: Option<Component>,
}

/// Which objects of a world a save can hold.
pub(crate) struct Savable<'w> {
    world: &'w World,
    /// Objects of the session, not of the level (the game instance's).
    session: HashSet<Entity>,
    /// Objects that go with a player: the level is kept without them.
    players: HashSet<Entity>,
    /// The level is being left.
    leaving: bool,
    /// Whether anything in the world has a rule of its own.
    has_rules: bool,
}

impl<'w> Savable<'w> {
    pub(crate) fn new(world: &'w World, session: HashSet<Entity>) -> Self {
        Self {
            world,
            session,
            players: HashSet::new(),
            leaving: false,
            has_rules: world
                .query::<&pulsar_class::SaveGameComponent>()
                .next()
                .is_some(),
        }
    }

    /// `players` go with a player, and what of the level is among them is not
    /// there when the level comes back.
    pub(crate) fn without(mut self, players: HashSet<Entity>) -> Self {
        self.players = players;
        self
    }

    /// The level is being left, and the session goes on without it.
    pub(crate) fn leaving(mut self) -> Self {
        self.leaving = true;
        self
    }

    /// Whether anything says of itself that it is saved, or not.
    pub(crate) fn has_rules(&self) -> bool {
        self.has_rules
    }

    pub(crate) fn is_leaving(&self) -> bool {
        self.leaving
    }

    /// Whether `object` leaves the level alive: a player's, or under the game
    /// instance.
    fn is_taken_along(&self, object: Entity) -> bool {
        self.is_players(object) || (self.leaving && self.is_session(object))
    }

    pub(crate) fn is(&self, object: Entity) -> bool {
        let world = self.world;
        world.is_alive(object)
            && world.stable_id_of(object).is_some()
            && !self.session.contains(&object)
            && !self.is_taken_along(object)
            // Made in play and without a file to come back from, or not of the
            // level at all.
            && (!level_instances::is_member(world, object)
                || sublevel_display::is_from_file(world, object))
            && world.get::<Transient>(object).is_none()
            // Another server keeps it.
            && world.get::<Copied>(object).is_none()
            && world.get::<crate::scripts::ScriptTag>(object).is_none()
            && if self.has_rules {
                pulsar_class::save_rule::is_saved(world, object)
            } else {
                pulsar_class::save_rule::SAVED_BY_DEFAULT
            }
    }

    /// Whether `object` goes with a player.
    pub(crate) fn is_players(&self, object: Entity) -> bool {
        self.players.contains(&object)
    }

    pub(crate) fn is_session(&self, object: Entity) -> bool {
        self.session.contains(&object)
    }
}

/// The object `id`, unless what is there of that name is only a copy of what
/// another server keeps: here it is as gone as before.
pub(super) fn kept_here(world: &World, id: &str) -> Option<Entity> {
    let object = world.entity_for(id)?;
    world.get::<Copied>(object).is_none().then_some(object)
}

/// The class instance that generated the object `id` for one of its slots, if
/// it still exists.
pub(super) fn generated_by(world: &World, id: &str) -> Option<Entity> {
    let (root, _slot) = id.rsplit_once('#')?;
    world
        .entity_for(root)
        .filter(|root| pulsar_class::world::is_class_root(world, *root))
}

/// The objects of `tracker`'s changes `savable` lets through, cloned. The
/// scripts are the driver's to add.
pub(crate) fn capture_objects(
    world: &World,
    tracker: &ChangeTracker,
    savable: &Savable,
) -> Capture {
    profiling::profile_scope!("save::capture_objects");
    let mut capture = Capture {
        sublevels: Shown::in_world(world),
        ..Capture::default()
    };
    // A sublevel that went and came again has its objects back.
    let is_back = |id: &str| {
        world
            .entity_for(id)
            .is_some_and(|now| tracker.level.contains_key(&now))
    };
    for (entity, id) in &tracker.level {
        // A thing the player took along is not there when they come back.
        if savable.is_taken_along(*entity) || !(world.is_alive(*entity) || is_back(id)) {
            capture.gone.insert(id.clone());
        }
    }
    capture.gone.extend(
        tracker
            .gone_before
            .iter()
            .filter(|id| {
                let now = kept_here(world, id);
                now.is_none_or(|object| savable.is_taken_along(object))
            })
            .cloned(),
    );

    let owners = tracker.written.iter();
    let owners = owners.filter_map(|instance| attachments::owner_of(world, *instance));
    let mut touched: HashSet<Entity> = owners.collect();
    for set in [
        &tracker.appeared,
        &tracker.moved,
        &tracker.shown,
        &tracker.reparented,
        &tracker.restructured,
    ] {
        touched.extend(set);
    }
    let among = |object| !savable.is_taken_along(object);
    for object in touched {
        if !savable.is(object) {
            continue;
        }
        let touched = Touched::since_the_level(tracker, object, &among);
        if let Some(captured) = capture_object(world, object, &touched) {
            if tracker.appeared.contains(&object) {
                capture.appeared.insert(captured.id.clone());
            }
            capture.objects.insert(captured.id.clone(), captured);
        }
    }
    capture
}

/// `objects`, a player's, whole: what they are made from and all they hold.
/// No level brings them back. The scripts are the driver's to add.
pub(crate) fn capture_player(savable: &Savable, objects: &HashSet<Entity>) -> Capture {
    profiling::profile_scope!("save::capture_player");
    let among = |object| objects.contains(&object);
    let whole = Touched::whole(&among);
    let kept = objects.iter().filter(|object| savable.is(**object));
    let objects = kept.filter_map(|object| capture_object(savable.world, *object, &whole));
    let objects: HashMap<_, _> = objects.map(|object| (object.id.clone(), object)).collect();
    Capture {
        appeared: objects.keys().cloned().collect(),
        objects,
        ..Capture::default()
    }
}

/// What of an object changed since its level loaded.
pub(super) struct Touched<'t> {
    /// What comes back with it.
    among: &'t dyn Fn(Entity) -> bool,
    appeared: bool,
    moved: bool,
    shown: bool,
    reparented: bool,
    restructured: bool,
    /// Has its component instances that were written.
    written: Option<&'t HashSet<Entity>>,
}

impl<'t> Touched<'t> {
    pub(super) fn since_the_level(
        tracker: &'t ChangeTracker,
        object: Entity,
        among: &'t dyn Fn(Entity) -> bool,
    ) -> Self {
        Self {
            among,
            appeared: tracker.appeared.contains(&object),
            moved: tracker.moved.contains(&object),
            shown: tracker.shown.contains(&object),
            reparented: tracker.reparented.contains(&object),
            restructured: tracker.restructured.contains(&object),
            written: Some(&tracker.written),
        }
    }

    /// Everything: no level brings it back, but what is `among` them.
    pub(super) fn whole(among: &'t dyn Fn(Entity) -> bool) -> Self {
        Self {
            among,
            appeared: true,
            moved: true,
            shown: true,
            reparented: true,
            restructured: true,
            written: None,
        }
    }
}

pub(super) fn capture_object(
    world: &World,
    object: Entity,
    touched: &Touched,
) -> Option<CapturedObject> {
    let id = world.stable_id_of(object)?.to_owned();
    let appeared = touched.appeared;
    let generator = generated_by(world, &id).filter(|root| (touched.among)(*root));
    // A generated child outlives its class instance only when play moved it
    // elsewhere: nothing would generate it again.
    let orphan = generator.is_none() && id.contains('#') && !appeared;
    let own_class = pulsar_class::world::class_instance_of(world, object);
    let spawned = (generator.is_none() && (appeared || orphan))
        .then(|| capture_spawned(world, object, own_class.as_ref()));
    let class = match generator {
        Some(root) => pulsar_class::world::class_instance_of(world, root),
        None => own_class,
    };

    let reparented = spawned.is_some() || touched.reparented;
    let mut misplaced = false;
    let transform = (reparented || touched.moved)
        .then(|| world.get::<Transform>(object).map(|t| t.load()))
        .flatten()
        .and_then(|now| {
            let state = TransformState::of(&now);
            if state.is_none() {
                tracing::warn!(object = %id, "Its transform is not a number; not saved");
                misplaced = true;
            }
            state
        });
    let visible = (spawned.is_some() || touched.shown)
        .then(|| world.get::<Visibility>(object).map(|v| v.visible))
        .flatten();

    let whole = spawned.is_some() || touched.restructured;
    let has_class = class.is_some();
    let keys = component_keys(world, object, has_class);
    let components = keys
        .iter()
        .filter(|(instance, _)| whole || touched.written.is_some_and(|w| w.contains(instance)))
        .filter_map(|(instance, key)| capture_component(world, *instance, key))
        .collect();
    Some(CapturedObject {
        id,
        change: false,
        spawned,
        class,
        parent: reparented.then(|| capture_parent(world, object)),
        transform,
        misplaced,
        visible,
        components,
        present: whole.then(|| keys.into_iter().map(|(_, key)| key).collect()),
    })
}

pub(super) fn capture_component(
    world: &World,
    instance: Entity,
    key: &ComponentKey,
) -> Option<CapturedComponent> {
    let snapshot = pulsar_world_registry::snapshot_instance(world, instance)?;
    Some(CapturedComponent {
        key: key.clone(),
        enabled: snapshot.enabled,
        value: match snapshot.value {
            InstanceValue::Value(value) => Some(value.into()),
            InstanceValue::Unresolved(_) => None,
        },
    })
}

pub(super) fn capture_parent(world: &World, object: Entity) -> ParentState {
    let parent = world.parent_of(object);
    let id = parent.and_then(|parent| world.stable_id_of(parent));
    id.map_or(ParentState::None, |id| ParentState::Object(id.to_owned()))
}

fn capture_spawned(world: &World, object: Entity, class: Option<&ClassInstance>) -> Spawned {
    Spawned {
        name: world
            .get::<Name>(object)
            .map(|name| name.0.clone())
            .unwrap_or_default(),
        kind: match world.get::<ObjectType>(object) {
            Some(ObjectType::Folder) => SpawnedKind::Folder,
            Some(ObjectType::Camera) => SpawnedKind::Camera,
            // A class instance's kind is its class, as in a level file.
            Some(ObjectType::Empty | ObjectType::Blueprint) | None => SpawnedKind::Empty,
        },
        class: class.map(ClassInstance::to_value),
        copy_of: world.get::<CopyOf>(object).map(|copy| copy.0.clone()),
        players: world.get::<PlayerSpawn>(object).is_some(),
        role: world
            .get::<RoleEntity>(object)
            .map(|role| role.role.to_owned()),
        props: world
            .get::<RenderProps>(object)
            .map(|props| props.props.clone())
            .unwrap_or_default(),
    }
}

/// `object`'s component instances a save speaks of, each with its key.
/// `slots`: whether their class slots mean something (their class instance
/// builds them again).
pub(super) fn component_keys(
    world: &World,
    object: Entity,
    slots: bool,
) -> Vec<(Entity, ComponentKey)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut keys = Vec::new();
    for instance in attachments::instances(world, object) {
        let Some(meta) = attachments::meta(world, instance) else {
            continue;
        };
        // The class reference is the object's own, and what a possession
        // attached is attached again by the next one.
        if meta.class_name == pulsar_class::CLASS_INSTANCE
            || world.get::<PossessionAttachment>(instance).is_some()
        {
            continue;
        }
        let slot = meta
            .class_slot
            .as_ref()
            .filter(|_| slots)
            .map(|slot| slot.slot_id.clone());
        let nth = if slot.is_some() {
            0
        } else {
            let count = counts.entry(meta.class_name.as_str()).or_default();
            *count += 1;
            *count - 1
        };
        keys.push((
            instance,
            ComponentKey {
                class: meta.class_name.clone(),
                slot,
                id: Some(meta.id.to_string()),
                nth,
            },
        ));
    }
    keys
}
