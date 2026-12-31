//! Scene operations expressed directly on `pulsar_scenedb::World`.
//!
//! Nothing here owns scene data. Identity lookup, hierarchy and selection are all
//! derived from the components in [`crate::components`], so there is no second
//! source of truth to keep in step with the world (and nothing to rebuild when a
//! world is swapped, undone or reloaded). Id and child lookups go through
//! indexes that follow the world's own change journals (`id_index`,
//! `child_index`).

use pulsar_scenedb::{Entity, World};

use crate::components::{
    Name, Parent, RenderProps, Selected, SiblingIndex, StableId, Transform, TransformValue,
    Visibility,
};
use crate::ObjectType;

impl crate::id_index::Identifies for StableId {
    type Id = String;
    fn id(&self) -> &String {
        &self.0
    }
}

/// Monotonic source for [`SiblingIndex`] values and generated ids. Process
/// wide on purpose (shared by every linked copy, through
/// [`crate::runtime`]): it only has to keep spawn order stable and ids
/// unique, and it never needs to agree between worlds.
fn next_ordinal() -> u64 {
    (crate::runtime::runtime().next_ordinal)()
}

/// A place after that of every object there is, as the next object to be made
/// gets it.
pub fn next_sibling_place() -> SiblingIndex {
    SiblingIndex(next_ordinal())
}

/// Bring the indexes behind [`SceneWorldExt::entity_for`],
/// [`SceneWorldExt::children_of`] and [`crate::attachments::instance_by_id`] up
/// to date with `world`. Returns whether one of them was behind.
///
/// Each of them reads what was written when it is next asked, so one that is
/// not asked for a while makes its next reader pay for all of it, and for a
/// scan of the world once a change journal has run over. What writes a lot over
/// many ticks (a level coming in or going out) calls this in each of them, so
/// every tick pays for its own.
pub fn follow_indexes(world: &World) -> bool {
    let objects = crate::id_index::follow::<StableId>(world);
    let instances = crate::id_index::follow::<crate::attachments::ComponentMeta>(world);
    let children = crate::child_index::follow(world);
    objects || instances || children
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SceneError {
    #[error("stable id '{0}' is already in use")]
    DuplicateId(String),
    #[error("reparenting '{0}' under '{1}' would create a cycle")]
    WouldCreateCycle(String, String),
    #[error("object '{1}' references parent '{0}', which hasn't been loaded yet")]
    UnknownParent(String, String),
}

/// Everything needed to spawn one scene object.
#[derive(Clone, Debug)]
pub struct SpawnObject {
    /// Generated (`object_N`) when `None`.
    pub stable_id: Option<String>,
    pub name: String,
    pub parent: Option<Entity>,
    pub transform: TransformValue,
    pub visibility: Visibility,
    pub object_type: ObjectType,
}

impl SpawnObject {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            stable_id: None,
            name: name.into(),
            parent: None,
            transform: TransformValue::default(),
            visibility: Visibility::default(),
            object_type: ObjectType::Empty,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.stable_id = Some(id.into());
        self
    }

    pub fn with_parent(mut self, parent: Option<Entity>) -> Self {
        self.parent = parent;
        self
    }

    pub fn with_object_type(mut self, object_type: ObjectType) -> Self {
        self.object_type = object_type;
        self
    }

    pub fn with_transform(mut self, transform: impl Into<TransformValue>) -> Self {
        self.transform = transform.into();
        self
    }

    pub fn with_visibility(mut self, visibility: Visibility) -> Self {
        self.visibility = visibility;
        self
    }
}

/// A world's id prefix and the owner that set it ([`World::extension`]).
#[derive(Default)]
struct IdNamespace(std::sync::RwLock<(u64, String)>);

/// A new owner for [`set_id_namespace`]; a later one outranks an earlier one.
pub fn new_id_namespace_owner() -> u64 {
    // The process's ordinal source: later is larger in every linked copy.
    next_ordinal()
}

/// Prefix every object id `world` generates from now on with `prefix`. A
/// shared editing session sets it to the participant's own, so two editors
/// never mint the same id (`docs/public/docs/engine-dev/multiplayer/shared-editing.md`, section 15).
/// It belongs to the world, so sessions on other worlds do not change it, and
/// a session that is still closing does not override a newer `owner`.
pub fn set_id_namespace(world: &World, owner: u64, prefix: &str) {
    if let Ok(mut ns) = world.extension::<IdNamespace>().0.write() {
        if owner >= ns.0 {
            *ns = (owner, prefix.to_string());
        }
    }
}

/// Drop the prefix `owner` set; a newer owner's stays.
pub fn clear_id_namespace(world: &World, owner: u64) {
    if let Ok(mut ns) = world.extension::<IdNamespace>().0.write() {
        if ns.0 == owner {
            ns.1.clear();
        }
    }
}

/// Whether a world's new objects get ids that no other world has.
#[derive(Default)]
struct UniqueIds(std::sync::atomic::AtomicBool);

/// Whether every object id `world` generates from now on is unique without
/// asking anyone. A level that is split into files needs it: two branches add
/// objects without knowing of each other.
pub fn set_unique_ids(world: &World, unique: bool) {
    let ids = world.extension::<UniqueIds>();
    ids.0.store(unique, std::sync::atomic::Ordering::Relaxed);
}

/// Give `object` an id that `world` does not have yet, in place of its own.
pub fn give_new_id(world: &mut World, object: Entity) {
    let id = generated_id(world);
    world.insert(object, StableId(id));
}

/// `requested` when it is free, a fresh `object_N` id when `None`, or a unique
/// one ([`set_unique_ids`]).
fn unique_stable_id(world: &World, requested: Option<String>) -> Result<String, SceneError> {
    match requested {
        Some(id) => {
            if world.entity_for(&id).is_some() {
                return Err(SceneError::DuplicateId(id));
            }
            Ok(id)
        }
        None => Ok(generated_id(world)),
    }
}

fn generated_id(world: &World) -> String {
    loop {
        let unique = world.extension::<UniqueIds>();
        if unique.0.load(std::sync::atomic::Ordering::Relaxed) {
            break uuid::Uuid::new_v4().to_string();
        }
        let namespace = world.extension::<IdNamespace>();
        let prefix = namespace
            .0
            .read()
            .map(|ns| ns.1.clone())
            .unwrap_or_default();
        let candidate = format!("{prefix}object_{}", next_ordinal());
        if world.entity_for(&candidate).is_none() {
            break candidate;
        }
    }
}

/// Scene helpers on `World`. Import the trait to use them.
pub trait SceneWorldExt {
    // ── Identity ────────────────────────────────────────────────────────
    fn entity_for(&self, stable_id: &str) -> Option<Entity>;
    fn stable_id_of(&self, entity: Entity) -> Option<&str>;

    // ── Hierarchy ───────────────────────────────────────────────────────
    /// Whether `entity` and every parent of it is visible
    /// ([`crate::shown::is_shown`]).
    fn is_shown(&self, entity: Entity) -> bool;
    fn parent_of(&self, entity: Entity) -> Option<Entity>;
    /// Ordered children of `parent`, or the root objects for `None`.
    fn children_of(&self, parent: Option<Entity>) -> Vec<Entity>;
    /// Every object beneath `root`, or every object for `None`, depth first:
    /// a parent before its children, siblings in order. `root` itself is not
    /// listed.
    fn descendants_of(&self, root: Option<Entity>) -> Vec<Entity>;
    fn reparent(&mut self, entity: Entity, new_parent: Option<Entity>) -> Result<(), SceneError>;
    fn reorder_sibling(&mut self, entity: Entity, target: Entity) -> bool;
    fn move_sibling_up(&mut self, entity: Entity) -> bool;
    fn move_sibling_down(&mut self, entity: Entity) -> bool;

    // ── Lifecycle ───────────────────────────────────────────────────────
    fn spawn_object(&mut self, spec: SpawnObject) -> Result<Entity, SceneError>;
    /// Make the already-spawned, still bare `entity` the object `spec`
    /// describes (the same components [`spawn_object`](Self::spawn_object)
    /// gives a new one). Lets a caller hand out an entity id first and fill
    /// it later, e.g. a script spawn applied at the end of the script phase.
    fn spawn_object_into(&mut self, entity: Entity, spec: SpawnObject) -> Result<(), SceneError>;
    /// Despawn `entity` and, recursively, its children, each together with
    /// its attached component instances.
    fn despawn_tree(&mut self, entity: Entity);

    // ── Selection ───────────────────────────────────────────────────────
    /// Single selection: clears every other [`Selected`] marker.
    fn select(&mut self, entity: Option<Entity>);
    /// Select exactly `entities`, in pick order: the last is the primary.
    /// Repeats and dead entities are skipped; an empty slice deselects.
    /// Objects whose place in the selection is unchanged are not written.
    fn select_all(&mut self, entities: &[Entity]);
    /// The primary selection: the most recently picked selected object.
    fn selected_entity(&self) -> Option<Entity>;
    fn selected_id(&self) -> Option<String>;
    /// Every selected object, in pick order (the primary last).
    fn selection(&self) -> Vec<Entity>;

    // ── Queries ─────────────────────────────────────────────────────────
    fn camera_entities(&self) -> Vec<Entity>;
}

impl SceneWorldExt for World {
    fn entity_for(&self, stable_id: &str) -> Option<Entity> {
        crate::id_index::find::<StableId, str>(self, stable_id)
    }

    fn stable_id_of(&self, entity: Entity) -> Option<&str> {
        self.get::<StableId>(entity).map(|id| id.0.as_str())
    }

    fn is_shown(&self, entity: Entity) -> bool {
        crate::shown::is_shown(self, entity)
    }

    fn parent_of(&self, entity: Entity) -> Option<Entity> {
        self.get::<Parent>(entity).map(|parent| parent.0)
    }

    fn children_of(&self, parent: Option<Entity>) -> Vec<Entity> {
        crate::child_index::children_of(self, parent)
    }

    fn descendants_of(&self, root: Option<Entity>) -> Vec<Entity> {
        crate::child_index::descendants_of(self, root)
    }

    fn reparent(&mut self, entity: Entity, new_parent: Option<Entity>) -> Result<(), SceneError> {
        if let Some(target) = new_parent {
            let mut cursor = Some(target);
            while let Some(current) = cursor {
                if current == entity {
                    return Err(SceneError::WouldCreateCycle(
                        self.stable_id_of(entity).unwrap_or_default().to_string(),
                        self.stable_id_of(target).unwrap_or_default().to_string(),
                    ));
                }
                cursor = self.parent_of(current);
            }
        }
        match new_parent {
            Some(parent) => {
                self.insert(entity, Parent(parent));
            }
            None => {
                self.remove::<Parent>(entity);
            }
        }
        // Appended after its new siblings.
        self.insert(entity, SiblingIndex(next_ordinal()));
        Ok(())
    }

    fn reorder_sibling(&mut self, entity: Entity, target: Entity) -> bool {
        if self.parent_of(entity) != self.parent_of(target) {
            return false;
        }
        let (Some(a), Some(b)) = (
            self.get::<SiblingIndex>(entity).copied(),
            self.get::<SiblingIndex>(target).copied(),
        ) else {
            return false;
        };
        // Equal indices would make the swap a no-op; give one side a fresh value.
        let a = if a == b {
            SiblingIndex(next_ordinal())
        } else {
            a
        };
        self.insert(entity, b);
        self.insert(target, a);
        true
    }

    fn move_sibling_up(&mut self, entity: Entity) -> bool {
        let siblings = self.children_of(self.parent_of(entity));
        match siblings.iter().position(|e| *e == entity) {
            Some(index) if index > 0 => self.reorder_sibling(entity, siblings[index - 1]),
            _ => false,
        }
    }

    fn move_sibling_down(&mut self, entity: Entity) -> bool {
        let siblings = self.children_of(self.parent_of(entity));
        match siblings.iter().position(|e| *e == entity) {
            Some(index) if index + 1 < siblings.len() => {
                self.reorder_sibling(entity, siblings[index + 1])
            }
            _ => false,
        }
    }

    fn spawn_object(&mut self, spec: SpawnObject) -> Result<Entity, SceneError> {
        let stable_id = unique_stable_id(self, spec.stable_id.clone())?;
        // One archetype transition for the whole object, not one per component.
        let entity = self.spawn_bundle((
            StableId(stable_id),
            Name(spec.name),
            Transform::new(spec.transform),
            spec.visibility,
            spec.object_type,
            SiblingIndex(next_ordinal()),
            RenderProps::default(),
        ));
        if let Some(parent) = spec.parent {
            self.insert(entity, Parent(parent));
        }
        Ok(entity)
    }

    fn spawn_object_into(&mut self, entity: Entity, spec: SpawnObject) -> Result<(), SceneError> {
        let stable_id = unique_stable_id(self, spec.stable_id.clone())?;
        self.insert_bundle(
            entity,
            (
                StableId(stable_id),
                Name(spec.name),
                Transform::new(spec.transform),
                spec.visibility,
                spec.object_type,
                SiblingIndex(next_ordinal()),
                RenderProps::default(),
            ),
        );
        if let Some(parent) = spec.parent {
            self.insert(entity, Parent(parent));
        }
        Ok(())
    }

    fn despawn_tree(&mut self, entity: Entity) {
        // The tree is read once, then taken apart from its leaves up.
        let below = self.descendants_of(Some(entity));
        for object in below.into_iter().rev().chain([entity]) {
            crate::attachments::detach_all(self, object);
            self.despawn(object);
        }
    }

    fn select(&mut self, entity: Option<Entity>) {
        match entity {
            Some(entity) => self.select_all(&[entity]),
            None => self.select_all(&[]),
        }
    }

    fn select_all(&mut self, entities: &[Entity]) {
        let mut wanted: Vec<Entity> = Vec::with_capacity(entities.len());
        for &entity in entities {
            if self.is_alive(entity) && !wanted.contains(&entity) {
                wanted.push(entity);
            }
        }
        let previous: Vec<(Entity, u64)> = self
            .query::<&Selected>()
            .map(|(entity, selected)| (entity, selected.order))
            .collect();
        for (entity, _) in &previous {
            if !wanted.contains(entity) {
                self.remove::<Selected>(*entity);
            }
        }
        for (order, &entity) in wanted.iter().enumerate() {
            let order = order as u64;
            let current = previous.iter().find(|(e, _)| *e == entity).map(|(_, o)| *o);
            if current != Some(order) {
                self.insert(entity, Selected { order });
            }
        }
    }

    fn selected_entity(&self) -> Option<Entity> {
        self.query::<&Selected>()
            .max_by_key(|(_, selected)| selected.order)
            .map(|(entity, _)| entity)
    }

    fn selection(&self) -> Vec<Entity> {
        let mut selected: Vec<(u64, Entity)> = self
            .query::<&Selected>()
            .map(|(entity, selected)| (selected.order, entity))
            .collect();
        selected.sort_by_key(|(order, _)| *order);
        selected.into_iter().map(|(_, entity)| entity).collect()
    }

    fn selected_id(&self) -> Option<String> {
        self.selected_entity()
            .and_then(|entity| self.stable_id_of(entity))
            .map(str::to_string)
    }

    fn camera_entities(&self) -> Vec<Entity> {
        self.query::<&ObjectType>()
            .filter(|(_, object_type)| matches!(object_type, ObjectType::Camera))
            .map(|(entity, _)| entity)
            .collect()
    }
}
