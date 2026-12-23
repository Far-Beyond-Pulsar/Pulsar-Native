//! The tick's half of a save: clones of what changed, and nothing else.
//!
//! It runs with the scene read-locked on the tick thread, so it encodes
//! nothing and reads no file: [`super::encode`] does that on a worker.

use std::collections::{HashMap, HashSet};

use engine_backend::scene::{
    attachments, level_instances, sublevel_display, Name, ObjectType, RenderProps, SceneWorldExt,
    Transform, Visibility,
};
use pulsar_class::replication::CopyOf;
use pulsar_class::ClassInstance;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::CapturedState;
use pulsar_world_registry::pulsar_scene_model::Transient;
use pulsar_world_registry::InstanceValue;

use super::format::{ComponentKey, ParentState, Spawned, SpawnedKind, TransformState};
use super::sublevels::Shown;
use super::track::ChangeTracker;
use crate::roles::RoleEntity;
use crate::scripting::driver::PossessionAttachment;

/// Everything of a save, before it is compared with the level file.
#[derive(Default)]
pub(crate) struct Capture {
    /// Ids of the level's objects that are gone.
    pub gone: Vec<String>,
    /// Ids of the objects alive that the level did not bring.
    pub appeared: HashSet<String>,
    pub objects: Vec<CapturedObject>,
    /// Script variables, by script instance id.
    pub scripts: Vec<(String, CapturedState)>,
    /// The objects those variables refer to.
    pub referred: HashMap<Entity, Referred>,
    /// Where the level is seen from ([`super::format::SaveData::viewed_from`]).
    pub viewed_from: Vec<[f64; 3]>,
    /// The levels shown inside this one.
    pub sublevels: Shown,
}

/// An object a script variable refers to.
pub(crate) struct Referred {
    pub id: String,
    /// The save holds it, or it is the session's own (the game instance).
    pub kept: bool,
}

#[derive(Default)]
pub(crate) struct CapturedObject {
    pub id: String,
    /// The object was made in play, and nothing else makes it again.
    pub spawned: Option<Spawned>,
    /// The class instance its components were built from: its own, or the one
    /// that generated it.
    pub class: Option<ClassInstance>,
    pub parent: Option<ParentState>,
    pub transform: Option<TransformState>,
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
    pub value: Option<Box<dyn std::any::Any + Send + Sync>>,
}

/// Which objects of a world a save can hold.
pub(crate) struct Savable<'w> {
    world: &'w World,
    /// Objects of the session, not of the level (the game instance's).
    session: HashSet<Entity>,
    /// The level is being left, and these objects go with the player.
    players: Option<HashSet<Entity>>,
    /// Whether anything in the world has a rule of its own.
    has_rules: bool,
}

impl<'w> Savable<'w> {
    pub(crate) fn new(world: &'w World, session: HashSet<Entity>) -> Self {
        Self {
            world,
            session,
            players: None,
            has_rules: world
                .query::<&pulsar_class::SaveGameComponent>()
                .next()
                .is_some(),
        }
    }

    /// The level is being left, and `players` go with the player: it is
    /// remembered without them.
    pub(crate) fn leaving(mut self, players: HashSet<Entity>) -> Self {
        self.players = Some(players);
        self
    }

    pub(crate) fn is_leaving(&self) -> bool {
        self.players.is_some()
    }

    /// Whether `object` leaves the level alive: the player's, or under the
    /// game instance.
    fn is_taken_along(&self, object: Entity) -> bool {
        self.players
            .as_ref()
            .is_some_and(|players| players.contains(&object) || self.is_session(object))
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
            && world.get::<crate::scripts::ScriptTag>(object).is_none()
            && if self.has_rules {
                pulsar_class::save_rule::is_saved(world, object)
            } else {
                pulsar_class::save_rule::SAVED_BY_DEFAULT
            }
    }

    pub(crate) fn is_session(&self, object: Entity) -> bool {
        self.session.contains(&object)
    }
}

/// The class instance that generated the object `id` for one of its slots, if
/// it still exists.
fn generated_by(world: &World, id: &str) -> Option<Entity> {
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
            capture.gone.push(id.clone());
        }
    }
    capture.gone.extend(
        tracker
            .gone_before
            .iter()
            .filter(|id| world.entity_for(id).is_none())
            .cloned(),
    );

    // The written component instances, by object.
    let mut written: HashMap<Entity, HashSet<Entity>> = HashMap::new();
    for &instance in &tracker.written {
        if let Some(owner) = attachments::owner_of(world, instance) {
            written.entry(owner).or_default().insert(instance);
        }
    }
    let mut touched: HashSet<Entity> = written.keys().copied().collect();
    for set in [
        &tracker.appeared,
        &tracker.moved,
        &tracker.shown,
        &tracker.reparented,
        &tracker.restructured,
    ] {
        touched.extend(set);
    }
    for object in touched {
        if !savable.is(object) {
            continue;
        }
        let written = written.get(&object);
        if let Some(captured) = capture_object(world, tracker, object, written) {
            if tracker.appeared.contains(&object) {
                capture.appeared.insert(captured.id.clone());
            }
            capture.objects.push(captured);
        }
    }
    capture
}

fn capture_object(
    world: &World,
    tracker: &ChangeTracker,
    object: Entity,
    written: Option<&HashSet<Entity>>,
) -> Option<CapturedObject> {
    let id = world.stable_id_of(object)?.to_owned();
    let appeared = tracker.appeared.contains(&object);
    let generator = generated_by(world, &id);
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

    let reparented = spawned.is_some() || tracker.reparented.contains(&object);
    let transform = (reparented || tracker.moved.contains(&object))
        .then(|| world.get::<Transform>(object).map(|t| t.load()))
        .flatten()
        .and_then(|now| {
            let state = TransformState::of(&now);
            if state.is_none() {
                tracing::warn!(object = %id, "Its transform is not a number; not saved");
            }
            state
        });
    let visible = (spawned.is_some() || tracker.shown.contains(&object))
        .then(|| world.get::<Visibility>(object).map(|v| v.visible))
        .flatten();

    let whole = spawned.is_some() || tracker.restructured.contains(&object);
    let has_class = class.is_some();
    let keys = component_keys(world, object, has_class);
    let components = keys
        .iter()
        .filter(|(instance, _)| whole || written.is_some_and(|w| w.contains(instance)))
        .filter_map(|(instance, key)| {
            let snapshot = pulsar_world_registry::snapshot_instance(world, *instance)?;
            Some(CapturedComponent {
                key: key.clone(),
                enabled: snapshot.enabled,
                value: match snapshot.value {
                    InstanceValue::Value(value) => Some(value),
                    InstanceValue::Unresolved(_) => None,
                },
            })
        })
        .collect();
    Some(CapturedObject {
        id,
        spawned,
        class,
        parent: reparented.then(|| match world.parent_of(object) {
            Some(parent) => world
                .stable_id_of(parent)
                .map_or(ParentState::None, |id| ParentState::Object(id.to_owned())),
            None => ParentState::None,
        }),
        transform,
        visible,
        components,
        present: whole.then(|| keys.into_iter().map(|(_, key)| key).collect()),
    })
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
