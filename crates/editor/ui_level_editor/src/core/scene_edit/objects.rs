//! Scene objects: queries, creation and removal, hierarchy, and name / visibility /
//! transform edits -- all directly on the world's components.
//!
//! An object is an entity carrying `StableId`, `Name`, `Transform`, `Visibility`,
//! `ObjectType`, `SiblingIndex` and `RenderProps`; parent links are a `Parent`
//! component and selection is a `Selected` marker. See
//! [`engine_backend::scene::SceneWorldExt`] for the helpers used here.

use std::collections::HashSet;

use engine_backend::scene::hierarchy_transform::{reparent_keeping_world, KeptPose};
use engine_backend::scene::{
    Name, ObjectType, RenderProps, SceneWorldExt, SpawnObject, StableId,
    Transform as WorldTransform, TransformValue, Visibility as WorldVisibility,
};
use pulsar_scenedb::{Entity, World};

use super::components::{clear_components, get_component_class_names, replace_components};
use super::{find_script_path, ComponentInstance, ObjectId, SceneObjectData, Transform};

// ── Read model ─────────────────────────────────────────────────────────────

/// Build a [`SceneObjectData`] for `entity` straight off its components: transform,
/// name, visibility, type and render props plus the derived `parent` / `children`
/// / `scene_path`. `props` are the object's own render props only: component
/// values are read from their instances, never copied into them.
pub fn entity_to_scene_object_data(world: &World, entity: Entity) -> SceneObjectData {
    scene_object_data(world, entity, &world.children_of(Some(entity)))
}

/// [`entity_to_scene_object_data`] with the children given: a caller that does
/// not want them passes none.
pub(super) fn scene_object_data(
    world: &World,
    entity: Entity,
    children: &[Entity],
) -> SceneObjectData {
    let transform = world
        .get::<WorldTransform>(entity)
        .map(|t| t.load())
        .unwrap_or_default();
    let visibility = world
        .get::<WorldVisibility>(entity)
        .copied()
        .unwrap_or_default();
    let render_props = world
        .get::<RenderProps>(entity)
        .cloned()
        .unwrap_or_default();
    let id_of = |e: Entity| world.stable_id_of(e).map(str::to_string);

    SceneObjectData {
        id: id_of(entity).unwrap_or_default(),
        name: name_of(world, entity),
        object_type: world
            .get::<ObjectType>(entity)
            .copied()
            .unwrap_or(ObjectType::Empty),
        transform: transform.into(),
        visible: visibility.visible,
        locked: visibility.locked,
        parent: world.parent_of(entity).and_then(id_of),
        children: children.iter().copied().filter_map(id_of).collect(),
        scene_path: scene_path(world, entity),
        props: render_props.props,
        component_instances: None,
    }
}

fn name_of(world: &World, entity: Entity) -> String {
    world
        .get::<Name>(entity)
        .map(|name| name.0.clone())
        .unwrap_or_default()
}

/// Name-joined path from the root to `entity` (`"Parent/Child"`), recomputed on
/// every read rather than stored.
fn scene_path(world: &World, entity: Entity) -> String {
    let mut parts = vec![name_of(world, entity)];
    let mut current = world.parent_of(entity);
    while let Some(parent) = current {
        parts.push(name_of(world, parent));
        current = world.parent_of(parent);
    }
    parts.reverse();
    parts.join("/")
}

// ── Queries ────────────────────────────────────────────────────────────────

/// All objects in depth-first order.
pub fn get_all_objects(world: &World) -> Vec<SceneObjectData> {
    profiling::profile_scope!("scene_edit::get_all_objects");
    world
        .descendants_of(None)
        .into_iter()
        .map(|entity| entity_to_scene_object_data(world, entity))
        .collect()
}

/// Root-level objects (no parent).
pub fn get_root_objects(world: &World) -> Vec<SceneObjectData> {
    world
        .children_of(None)
        .into_iter()
        .map(|e| entity_to_scene_object_data(world, e))
        .collect()
}

/// Minimal hierarchy projection: component-backed object rows plus root ids.
/// This is intentionally not a history snapshot and does not merge expensive
/// component metadata; hierarchy editing reads those details on demand.
pub fn get_hierarchy_projection(world: &World) -> (Vec<HierarchyObjectProjection>, Vec<ObjectId>) {
    profiling::profile_scope!("scene_edit::get_hierarchy_projection");

    let icons = crate::extend::object_icon_registrations();
    let objects = world
        .descendants_of(None)
        .into_iter()
        // A component's generated parts are their owner, not rows of their own.
        .filter(|&entity| {
            world
                .get::<engine_backend::scene::level_instances::InternalPart>(entity)
                .is_none()
        })
        .map(|entity| hierarchy_row(world, entity, &world.children_of(Some(entity)), &icons))
        .collect();
    let root_ids = world
        .children_of(None)
        .iter()
        .filter_map(|entity| world.stable_id_of(*entity).map(str::to_string))
        .collect();
    (objects, root_ids)
}

/// What changed in the world since the hierarchy last looked, read from
/// SceneDB's change journals instead of the world's revision.
///
/// The world revision moves on every write: each frame of a gizmo drag
/// (transforms), each selection change. This watch opens a journal for each
/// component a row is built from and says which objects were written, so a
/// drag costs the outliner nothing and an edit costs the rows it touched.
///
/// Values a row derives from a component instance's fields (a mesh's
/// movability) are not journaled here; they change through edits, which
/// advance the undo history, so the caller also keys on that.
pub struct HierarchyWatch {
    cursors: Vec<(Touches, pulsar_scenedb::ChangeCursor)>,
    selection: pulsar_scenedb::ChangeCursor,
    scratch: Vec<pulsar_scenedb::ComponentChange>,
}

/// Which rows a write to a component changes.
#[derive(Clone, Copy)]
enum Touches {
    /// The object's own.
    Own,
    /// Also those of everything under the object.
    Below,
    /// The list of children the object is in.
    List,
    /// The list, the object and everything under it.
    ListAndBelow,
    /// As `Below`, for the object a component instance is attached to.
    OwnerAndBelow,
}

/// What [`HierarchyWatch::poll`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HierarchyChanges {
    /// Which objects changed is not known: every row must be read again.
    pub all: bool,
    /// Objects whose own row changed.
    pub own: HashSet<Entity>,
    /// Objects whose row changed, and those of everything under them.
    pub below: HashSet<Entity>,
    /// Objects added, removed or moved: a list of children changed.
    pub lists: HashSet<Entity>,
    /// Which objects are selected changed.
    pub selection: bool,
    /// The values of components may have changed (set by the panel).
    pub fields: bool,
    /// What is in closed regions changed (set by the panel).
    pub regions: bool,
}

impl HierarchyChanges {
    /// With more objects than this, reading every row shown is no slower.
    const MOST: usize = 1 << 14;

    pub fn everything() -> Self {
        Self {
            all: true,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Add what `later` found.
    pub fn merge(&mut self, later: Self) {
        self.all |= later.all;
        self.selection |= later.selection;
        self.fields |= later.fields;
        self.regions |= later.regions;
        self.own.extend(later.own);
        self.below.extend(later.below);
        self.lists.extend(later.lists);
        if self.own.len() + self.below.len() + self.lists.len() > Self::MOST {
            self.all = true;
        }
        if self.all {
            self.own.clear();
            self.below.clear();
            self.lists.clear();
        }
    }
}

impl HierarchyWatch {
    pub fn new(world: &World) -> Self {
        use engine_backend::scene::{
            level_instances::{InternalPart, LevelInstanceMember},
            ComponentAttachments, Parent, Selected, SiblingIndex,
        };
        let cursors = vec![
            (Touches::Own, world.open_change_cursor::<Name>()),
            (Touches::Own, world.open_change_cursor::<ObjectType>()),
            (Touches::Own, world.open_change_cursor::<RenderProps>()),
            (
                Touches::Below,
                world.open_change_cursor::<WorldVisibility>(),
            ),
            (
                Touches::Below,
                world.open_change_cursor::<ComponentAttachments>(),
            ),
            (
                Touches::Below,
                world.open_change_cursor::<LevelInstanceMember>(),
            ),
            (Touches::List, world.open_change_cursor::<SiblingIndex>()),
            (Touches::List, world.open_change_cursor::<InternalPart>()),
            (
                Touches::ListAndBelow,
                world.open_change_cursor::<StableId>(),
            ),
            (Touches::ListAndBelow, world.open_change_cursor::<Parent>()),
            (
                Touches::OwnerAndBelow,
                world.open_change_cursor::<pulsar_class::ClassInstance>(),
            ),
        ];
        Self {
            cursors,
            selection: world.open_change_cursor::<Selected>(),
            scratch: Vec::new(),
        }
    }

    /// Consume everything journaled since the last poll. A journal that
    /// overflowed (or a world that was replaced) is a change of everything.
    pub fn poll(&mut self, world: &World) -> HierarchyChanges {
        use pulsar_scenedb::ChangeRead;
        let mut changes = HierarchyChanges::default();
        for (touches, cursor) in &mut self.cursors {
            self.scratch.clear();
            // Read every cursor, even after a loss, so none lags behind.
            changes.all |= world.read_changes(cursor, &mut self.scratch) == ChangeRead::Overflowed;
            for entity in self.scratch.iter().map(|change| change.entity) {
                match touches {
                    Touches::Own => {
                        changes.own.insert(entity);
                    }
                    Touches::Below => {
                        changes.below.insert(entity);
                    }
                    Touches::List => {
                        changes.lists.insert(entity);
                    }
                    Touches::ListAndBelow => {
                        changes.lists.insert(entity);
                        changes.below.insert(entity);
                    }
                    // Taken off, it has no owner, whose attachments then changed.
                    Touches::OwnerAndBelow => changes
                        .below
                        .extend(engine_backend::scene::attachments::owner_of(world, entity)),
                }
            }
        }
        self.scratch.clear();
        let selection = world.read_changes(&mut self.selection, &mut self.scratch);
        changes.selection = selection == ChangeRead::Overflowed || !self.scratch.is_empty();
        changes
    }
}

/// Minimal data needed to paint one hierarchy row.
#[derive(Clone, Debug)]
pub struct HierarchyObjectProjection {
    pub id: ObjectId,
    pub name: String,
    pub object_type: ObjectType,
    pub visible: bool,
    /// Its own flag says visible, but a parent hides it.
    pub hidden_by_parent: bool,
    pub children: Vec<ObjectId>,
    pub icon_asset: Option<String>,
    /// The icon and colour a kind's components give the object
    /// ([`crate::extend::ObjectIconRegistration`]).
    pub kind_icon: Option<(ui::IconName, gpui::Hsla)>,
}

/// The row of `entity`, whose children are `children`.
pub fn hierarchy_row(
    world: &World,
    entity: Entity,
    children: &[Entity],
    icons: &[&'static crate::extend::ObjectIconRegistration],
) -> HierarchyObjectProjection {
    let visibility = world
        .get::<WorldVisibility>(entity)
        .copied()
        .unwrap_or_default();
    let icon_asset = world
        .get::<RenderProps>(entity)
        .and_then(|props| props.props.get("icon_asset"))
        .and_then(|value| value.as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned);
    let id_of = |e: Entity| world.stable_id_of(e).map(str::to_string);
    HierarchyObjectProjection {
        id: id_of(entity).unwrap_or_default(),
        name: name_of(world, entity),
        object_type: world
            .get::<ObjectType>(entity)
            .copied()
            .unwrap_or(ObjectType::Empty),
        visible: visibility.visible,
        hidden_by_parent: visibility.visible && !world.is_shown(entity),
        children: children.iter().copied().filter_map(id_of).collect(),
        icon_asset,
        kind_icon: crate::extend::object_icon_with(icons, world, entity),
    }
}

/// Number of root-level objects, without building their data.
pub fn root_count(world: &World) -> usize {
    world.children_of(None).len()
}

// ── Targeted reads ─────────────────────────────────────────────────────────
//
// The bound-field editors refresh these on every scene revision bump under the
// current selection (gizmo drags, AI edits, typing). Each reads exactly one
// component and allocates almost nothing, unlike [`get_object`], whose cost is
// O(object data).

/// Just the object's transform.
pub fn get_object_transform(world: &World, id: &str) -> Option<Transform> {
    let entity = world.entity_for(id)?;
    world.get::<WorldTransform>(entity).map(|t| t.load().into())
}

/// Just the object's name.
pub fn get_object_name(world: &World, id: &str) -> Option<String> {
    let entity = world.entity_for(id)?;
    Some(world.get::<Name>(entity)?.0.clone())
}

/// Whether the object itself is set to stay in the world of a level that streams
/// (`engine_backend::scene::level_streaming::ALWAYS_LOADED_PROP`).
pub fn is_always_loaded(world: &World, id: &str) -> Option<bool> {
    let entity = world.entity_for(id)?;
    let props = &world
        .get::<engine_backend::scene::RenderProps>(entity)?
        .props;
    let always = props.get(engine_backend::scene::level_streaming::ALWAYS_LOADED_PROP);
    Some(always.and_then(|it| it.as_bool()).unwrap_or(false))
}

/// Just the layer the object itself is put in
/// (`engine_backend::scene::level_streaming::layers`); empty for none.
pub fn get_object_layer(world: &World, id: &str) -> Option<String> {
    let entity = world.entity_for(id)?;
    let props = &world
        .get::<engine_backend::scene::RenderProps>(entity)?
        .props;
    let layer = props.get(engine_backend::scene::level_streaming::layers::LAYER_PROP);
    let layer = layer.and_then(|layer| layer.as_str());
    Some(layer.unwrap_or_default().to_owned())
}

/// Just the range the object itself is loaded from in a level that streams, in
/// metres (`engine_backend::scene::level_streaming::LOAD_RANGE_PROP`); empty for
/// none.
pub fn get_load_range(world: &World, id: &str) -> Option<String> {
    let entity = world.entity_for(id)?;
    let props = &world.get::<RenderProps>(entity)?.props;
    let metres = engine_backend::scene::level_streaming::load_range_of(props);
    Some(metres.map_or_else(String::new, |metres| metres.to_string()))
}

/// Set that range as it was `typed`. What is no range sets none. Whether
/// anything changed.
pub fn set_load_range(object: &mut SceneObjectData, typed: &str) -> bool {
    use engine_backend::scene::level_streaming::{load_range_of, LOAD_RANGE_PROP};
    let before = load_range_of(&object.props);
    let typed = typed.trim().parse::<f64>().ok();
    match typed.filter(|metres| metres.is_finite() && *metres > 0.0) {
        Some(metres) => {
            let metres = serde_json::Value::from(metres);
            object.props.insert(LOAD_RANGE_PROP.to_owned(), metres);
        }
        None => {
            object.props.remove(LOAD_RANGE_PROP);
        }
    }
    load_range_of(&object.props) != before
}

/// Just the object's `(visible, locked)` flags.
pub fn get_object_visibility(world: &World, id: &str) -> Option<(bool, bool)> {
    let entity = world.entity_for(id)?;
    let v = world.get::<WorldVisibility>(entity)?;
    Some((v.visible, v.locked))
}

/// Single object by ID, `None` if not found.
pub fn get_object(world: &World, id: &str) -> Option<SceneObjectData> {
    let entity = world.entity_for(id)?;
    Some(entity_to_scene_object_data(world, entity))
}

/// `ids` without repeats and without an object that is under another of them,
/// in the order given. An id that is not in the level is kept.
pub fn top_level(world: &World, ids: &[ObjectId]) -> Vec<ObjectId> {
    let named: std::collections::HashSet<Entity> =
        ids.iter().filter_map(|id| world.entity_for(id)).collect();
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .filter(|id| seen.insert(id.as_str()))
        .filter(|id| {
            !world
                .entity_for(id)
                .is_some_and(|it| under_any(world, it, &named))
        })
        .cloned()
        .collect()
}

/// Whether one of `ancestors` is above `entity`.
fn under_any(world: &World, entity: Entity, ancestors: &std::collections::HashSet<Entity>) -> bool {
    let mut at = world.parent_of(entity);
    while let Some(parent) = at {
        if ancestors.contains(&parent) {
            return true;
        }
        at = world.parent_of(parent);
    }
    false
}

/// Direct children of `id`.
pub fn get_children(world: &World, id: &str) -> Vec<ObjectId> {
    let Some(entity) = world.entity_for(id) else {
        return Vec::new();
    };
    world
        .children_of(Some(entity))
        .into_iter()
        .filter_map(|e| world.stable_id_of(e).map(str::to_string))
        .collect()
}

// ── Selection ──────────────────────────────────────────────────────────────

/// Select an object by id (`None` deselects). An unknown id is treated as a
/// deselect: selecting a since-removed id is a normal race between UI and render
/// threads, not an error.
pub fn select_object(world: &mut World, id: Option<&str>) {
    let entity = id.and_then(|id| world.entity_for(id));
    set_selection(world, &entity.into_iter().collect::<Vec<_>>());
}

/// Select exactly `ids`, in pick order (the last is the primary). Unknown ids
/// are skipped; an empty list deselects.
pub fn select_objects(world: &mut World, ids: &[ObjectId]) {
    let entities: Vec<Entity> = ids.iter().filter_map(|id| world.entity_for(id)).collect();
    set_selection(world, &entities);
}

/// Selects `entities`. A selection that changes drops the sub-objects selected inside the last
/// one; reselecting what is selected keeps them (the panels do that after a viewport click).
fn set_selection(world: &mut World, entities: &[Entity]) {
    let changed = world.selection() != entities;
    world.select_all(entities);
    if changed {
        engine_backend::scene::pick::clear_instance_selection(world);
    }
}

/// Every selected object's id, in pick order (the primary last).
pub fn selected_object_ids(world: &World) -> Vec<ObjectId> {
    world
        .selection()
        .into_iter()
        .filter_map(|entity| world.stable_id_of(entity).map(str::to_string))
        .collect()
}

pub fn get_selected_object_id(world: &World) -> Option<ObjectId> {
    world.selected_id()
}

pub fn get_selected_object(world: &World) -> Option<SceneObjectData> {
    let entity = world.selected_entity()?;
    Some(entity_to_scene_object_data(world, entity))
}

// ── Creation / removal ─────────────────────────────────────────────────────

/// Add an object. Returns the assigned `ObjectId`, or an empty string when the
/// caller-supplied id or parent is invalid (an add must never turn a duplicate or
/// stale reference into a different object while the caller keeps using the
/// original ID).
///
/// A Blueprint object described by a legacy class path (a
/// `ScriptComponent.script_asset` or flat `script_asset` prop) becomes a
/// placed class instance.
pub fn add_object(world: &mut World, obj: SceneObjectData, parent: Option<ObjectId>) -> ObjectId {
    profiling::profile_scope!("scene_edit::add_object");
    if !obj.id.is_empty() && world.entity_for(&obj.id).is_some() {
        tracing::error!(id = %obj.id, "rejected duplicate object ID");
        return String::new();
    }
    if let Some(parent_id) = parent.as_deref() {
        if world.entity_for(parent_id).is_none() {
            tracing::error!(parent = %parent_id, "rejected missing parent");
            return String::new();
        }
    }
    let transform = match validate_transform(&obj.transform) {
        Ok(transform) => transform,
        Err(reason) => {
            tracing::error!(id = %obj.id, name = %obj.name, "rejected object: {reason}");
            return String::new();
        }
    };

    // v2 scene objects may carry component instances inline. Preserve those
    // instances before the normal hydration pass; otherwise World-registered
    // components (notably StaticMeshComponent) never reach the live world.
    let inline_components = obj
        .component_instances
        .as_ref()
        .and_then(serde_json::Value::as_array)
        .map(|instances| {
            instances
                .iter()
                .filter_map(|instance| {
                    let object = instance.as_object()?;
                    Some(ComponentInstance {
                        class_name: object.get("class_name")?.as_str()?.to_string(),
                        enabled: object
                            .get("enabled")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(true),
                        data: object
                            .get("data")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // (A bare `props.mesh_asset` in an older level becomes a mesh component
    // in the load migration, `pulsar_class::records`, not here.)
    let blueprint_script_path = (obj.object_type == ObjectType::Blueprint)
        .then(|| find_script_path(&obj.props, obj.component_instances.as_ref()))
        .filter(|path| !path.trim().is_empty());

    let parent_entity = parent.as_deref().and_then(|p| world.entity_for(p));
    let spec = SpawnObject {
        stable_id: (!obj.id.is_empty()).then(|| obj.id.clone()),
        name: obj.name.clone(),
        parent: parent_entity,
        transform: (&transform).into(),
        visibility: WorldVisibility {
            visible: obj.visible,
            locked: obj.locked,
        },
        object_type: obj.object_type,
    };
    let entity = match world.spawn_object(spec.clone()) {
        Ok(entity) => entity,
        Err(err) => {
            tracing::warn!("add_object: {err}, auto-assigning a new id");
            let mut spec = spec;
            spec.stable_id = None;
            world
                .spawn_object(spec)
                .expect("auto-assigned stable id cannot collide")
        }
    };
    let object_id = world.stable_id_of(entity).unwrap_or_default().to_string();
    if let Some(mut render_props) = world.get_mut::<RenderProps>(entity) {
        render_props.props = obj.props;
    }
    engine_backend::scene::frames::apply_frame_prop(world, entity);
    engine_backend::scene::partitions::apply_space_prop(world, entity);
    if !inline_components.is_empty() {
        replace_components(world, &object_id, &inline_components);
    }

    // Legacy callers still describe a placed class by its directory path
    // (`ScriptComponent.script_asset` or a flat `script_asset` prop). A path
    // that names a class becomes a real class instance.
    if let Some(script_path) = blueprint_script_path {
        adopt_legacy_script_path(world, &object_id, &script_path);
    }
    object_id
}

/// Turn a Blueprint object's legacy script path (a class directory) into a
/// `ClassInstance`. A path that names no class is left as it is, with a
/// warning: `ScriptComponent` is retired and nothing runs it.
fn adopt_legacy_script_path(world: &mut World, object_id: &str, script_path: &str) {
    if get_component_class_names(world, object_id)
        .iter()
        .any(|class| class == pulsar_class::CLASS_INSTANCE)
    {
        return;
    }
    let registry = super::classes::registry_for_script_asset(script_path);
    let Some(entry) = registry.resolve_script_asset(script_path).cloned() else {
        tracing::warn!(
            object = %object_id,
            script = %script_path,
            "Blueprint object names a script path that is not a class; it has no class instance"
        );
        return;
    };
    let Some(entity) = world.entity_for(object_id) else {
        return;
    };
    // Drop the class's ScriptComponent: the ClassInstance replaces it. A
    // retired ScriptComponent is an unresolved instance; its path is in the
    // kept payload.
    let script_components: Vec<Entity> =
        engine_backend::scene::attachments::instances(world, entity)
            .into_iter()
            .filter(|instance| {
                engine_backend::scene::attachments::meta(world, *instance)
                    .is_some_and(|meta| meta.class_name == "ScriptComponent")
                    && world
                        .get::<engine_backend::scene::attachments::UnresolvedComponent>(*instance)
                        .and_then(|unresolved| unresolved.data.get("script_asset"))
                        .and_then(serde_json::Value::as_str)
                        .and_then(|p| registry.resolve_script_asset(p))
                        .is_some()
            })
            .collect();
    for instance in script_components {
        engine_backend::scene::attachments::detach(world, instance);
    }
    pulsar_class::world::store_class_instance(
        world,
        entity,
        &pulsar_class::ClassInstance::new(entry.id.clone(), entry.name.clone()),
    );
    if let Some(mut render_props) = world.get_mut::<RenderProps>(entity) {
        render_props.props.remove("script_asset");
    }
    super::classes::rebuild_instance(world, object_id, &registry);
}

/// Add a folder object. Returns its id.
pub fn add_folder(world: &mut World, name: &str, parent: Option<ObjectId>) -> ObjectId {
    let obj = SceneObjectData {
        id: String::new(),
        name: name.to_string(),
        object_type: ObjectType::Folder,
        transform: Transform::default(),
        visible: true,
        locked: false,
        parent: parent.clone(),
        children: vec![],
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    };
    add_object(world, obj, parent)
}

/// Remove an object and all of its descendants. Returns `true` if found.
pub fn remove_object(world: &mut World, id: &str) -> bool {
    profiling::profile_scope!("scene_edit::remove_object");
    let Some(entity) = world.entity_for(id) else {
        return false;
    };
    // Despawning the tree detaches (despawns) every object's component
    // instances, and despawn clears each entity's GPU rows.
    world.despawn_tree(entity);
    true
}

/// Remove every object. Each one is despawned on its own, so one whose parent
/// is gone goes too.
pub fn clear(world: &mut World) {
    profiling::profile_scope!("scene_edit::clear");
    let objects: Vec<Entity> = world
        .query::<&StableId>()
        .map(|(entity, _)| entity)
        .collect();
    for entity in objects {
        engine_backend::scene::attachments::detach_all(world, entity);
        world.despawn(entity);
    }
    tracing::info!("Scene cleared – ready for new level");
}

/// Write updated transform, name, visibility and props back to an existing object.
pub fn update_object(world: &mut World, obj: SceneObjectData) -> bool {
    profiling::profile_scope!("scene_edit::update_object");
    let id = obj.id.clone();
    let Some(entity) = world.entity_for(&id) else {
        return false;
    };
    let transform = match validate_transform(&obj.transform) {
        Ok(transform) => transform,
        Err(reason) => {
            tracing::error!(object = %id, "rejected object update: {reason}");
            return false;
        }
    };
    world.insert(entity, WorldTransform::new((&transform).into()));
    world.insert(entity, Name(obj.name));
    world.insert(
        entity,
        WorldVisibility {
            visible: obj.visible,
            locked: obj.locked,
        },
    );
    if let Some(mut render_props) = world.get_mut::<RenderProps>(entity) {
        render_props.props = obj.props;
    }
    engine_backend::scene::frames::apply_frame_prop(world, entity);
    engine_backend::scene::partitions::apply_space_prop(world, entity);
    super::classes::relayout_children(world, &id);
    true
}

// ── Property setters ───────────────────────────────────────────────────────

/// Rename an object. Fields of other objects that named it by its old name go
/// on naming it: they get the new name, or its id when the new name would not
/// lead to it alone.
pub fn set_name(world: &mut World, id: &str, name: String) -> bool {
    let Some(entity) = world.entity_for(id) else {
        return false;
    };
    let Some(old) = world.get::<Name>(entity).map(|name| name.0.clone()) else {
        return false;
    };
    // By the old name only if it led here alone, and not to an id.
    let others_named = |wanted: &str, world: &World| {
        world
            .query::<&Name>()
            .any(|(other, name)| other != entity && name.0 == wanted)
    };
    let referrers = if old != name && !others_named(&old, world) {
        name_referrers(world, &old)
    } else {
        Vec::new()
    };
    let replacement = if !name.is_empty()
        && name.trim() == name
        && !others_named(&name, world)
        && world.entity_for(&name).is_none()
    {
        name.clone()
    } else {
        id.to_owned()
    };
    world.insert(entity, Name(name));
    let renamed = |text: &str| (text == old).then(|| replacement.clone());
    for (_, instance) in referrers {
        pulsar_world_registry::rename_object_references(world, instance, &renamed);
    }
    true
}

/// The components that name an object by `name`, with the object each is on.
/// A sublevel's own objects are left out: their file says what they name.
fn name_referrers(world: &World, name: &str) -> Vec<(Entity, Entity)> {
    // A text that is also an id means that object, not the one of this name.
    if name.is_empty() || world.entity_for(name).is_some() {
        return Vec::new();
    }
    world
        .query::<&StableId>()
        .filter(|&(object, _)| {
            world
                .get::<engine_backend::scene::level_instances::LevelInstanceMember>(object)
                .is_none()
        })
        .flat_map(|(object, _)| {
            engine_backend::scene::attachments::instances(world, object)
                .into_iter()
                .map(move |instance| (object, instance))
        })
        .filter(|&(_, instance)| {
            pulsar_world_registry::object_references(world, instance)
                .iter()
                .any(|text| text.trim() == name)
        })
        .collect()
}

/// The ids of the objects that renaming `id` would rewrite, for its undo step.
pub fn rename_referrers(world: &World, id: &str) -> Vec<String> {
    let Some(name) = world
        .entity_for(id)
        .and_then(|entity| world.get::<Name>(entity))
        .map(|name| name.0.clone())
    else {
        return Vec::new();
    };
    name_referrers(world, &name)
        .into_iter()
        .filter_map(|(object, _)| world.stable_id_of(object).map(str::to_owned))
        .filter(|object| object != id)
        .collect()
}

fn edit_visibility(world: &mut World, id: &str, edit: impl FnOnce(&mut WorldVisibility)) -> bool {
    let Some(entity) = world.entity_for(id) else {
        return false;
    };
    let mut visibility = world
        .get::<WorldVisibility>(entity)
        .copied()
        .unwrap_or_default();
    edit(&mut visibility);
    world.insert(entity, visibility);
    true
}

pub fn set_visible(world: &mut World, id: &str, visible: bool) -> bool {
    edit_visibility(world, id, |v| v.visible = visible)
}

pub fn set_locked(world: &mut World, id: &str, locked: bool) -> bool {
    edit_visibility(world, id, |v| v.locked = locked)
}

/// Narrow transform update of the object's own (parent-relative) transform --
/// writes only the transform component, with no
/// whole-object round trip and no component re-hydration. `None` fields are left
/// unchanged; returns `false` if nothing actually changed or the object doesn't
/// exist.
///
/// A shared write: a scene read lock is enough, so it runs beside a frame.
pub fn set_transform(
    world: &World,
    id: &str,
    position: Option<[f64; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
) -> bool {
    move_object(world, id, position, rotation, scale)
        .written
        .is_some()
}

/// What [`move_object`] wrote.
#[derive(Default)]
pub struct Moved {
    /// The object and the transform it now has; `None` when nothing changed.
    pub written: Option<(Entity, TransformValue)>,
    /// Generated children of a class root, laid out again after it.
    pub children: Vec<ObjectId>,
}

/// [`set_transform`], saying what it wrote.
pub fn move_object(
    world: &World,
    id: &str,
    position: Option<[f64; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
) -> Moved {
    profiling::profile_scope!("scene_edit::set_transform");
    let scale = match validate_transform_fields(position, rotation, scale) {
        Ok(scale) => scale,
        Err(reason) => {
            tracing::error!(object = %id, "rejected transform: {reason}");
            return Moved::default();
        }
    };
    let Some(entity) = world.entity_for(id) else {
        return Moved::default();
    };
    let Some(current) = world.get::<WorldTransform>(entity).map(|t| t.load()) else {
        return Moved::default();
    };
    let position = position.filter(|p| current.position != *p);
    let rotation = rotation.filter(|r| current.rotation != *r);
    let scale = scale.filter(|s| current.scale != *s);
    if position.is_none() && rotation.is_none() && scale.is_none() {
        return Moved::default();
    }
    // Only the fields named are written, so a concurrent writer of another
    // field keeps its value.
    let written = world
        .shared_view()
        .update::<WorldTransform>(entity, |transform| {
            if let Some(p) = position {
                transform.position = p;
            }
            if let Some(r) = rotation {
                transform.rotation = r;
            }
            if let Some(s) = scale {
                transform.scale = s;
            }
        });
    let Ok(written) = written else {
        return Moved::default();
    };
    Moved {
        written: Some((entity, written)),
        // A class instance's generated children follow their root.
        children: super::classes::relayout_children(world, id),
    }
}

// ── Transform validation ───────────────────────────────────────────────────
//
// The editor's write boundary: every transform an edit stores passes
// through [`add_object`], [`update_object`] or [`set_transform`]. A zero
// scale leaves an object nobody can see or pick, with its children out of
// reach (`hierarchy_transform::local_for_world`). Non-finite values are
// refused outright: NaN serializes as `null`, which the level then fails to
// load.

/// Smallest magnitude a scale axis may have.
pub const MIN_SCALE: f32 = 1e-6;

/// `transform` as an edit may store it: `Err` names a non-finite
/// component; a scale axis closer to zero than [`MIN_SCALE`] is moved to
/// it, keeping its sign.
pub fn validate_transform(transform: &Transform) -> Result<Transform, String> {
    let scale = validate_transform_fields(
        Some(transform.position),
        Some(transform.rotation),
        Some(transform.scale),
    )?
    .unwrap_or(transform.scale);
    Ok(Transform {
        position: transform.position,
        rotation: transform.rotation,
        scale,
    })
}

/// [`validate_transform`] for the fields a [`set_transform`] changes: the
/// clamped scale comes back, or `Err` names the non-finite field.
pub fn validate_transform_fields(
    position: Option<[f64; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
) -> Result<Option<[f32; 3]>, String> {
    if let Some(p) = position.filter(|p| !p.iter().all(|v| v.is_finite())) {
        return Err(format!("position {p:?} is not finite"));
    }
    if let Some(r) = rotation.filter(|r| !r.iter().all(|v| v.is_finite())) {
        return Err(format!("rotation {r:?} is not finite"));
    }
    if let Some(s) = scale.filter(|s| !s.iter().all(|v| v.is_finite())) {
        return Err(format!("scale {s:?} is not finite"));
    }
    Ok(scale.map(|s| s.map(clamp_scale_axis)))
}

/// `value` at least [`MIN_SCALE`] in magnitude, keeping its sign (a
/// negative scale mirrors, and stays a mirror).
fn clamp_scale_axis(value: f32) -> f32 {
    if value.abs() >= MIN_SCALE {
        value
    } else if value.is_sign_negative() {
        -MIN_SCALE
    } else {
        MIN_SCALE
    }
}

/// Re-parent an object (cycle-safe). `None` when it is refused; otherwise
/// whether the object still looks as it did.
pub fn reparent_object(
    world: &mut World,
    id: &str,
    new_parent: Option<ObjectId>,
) -> Option<KeptPose> {
    profiling::profile_scope!("scene_edit::reparent_object");
    let entity = world.entity_for(id)?;
    let new_parent_entity = match new_parent {
        Some(ref parent_id) => Some(world.entity_for(parent_id)?),
        None => None,
    };
    // The object stays where it is in the world; its local transform is
    // rewritten for the new parent.
    reparent_keeping_world(world, entity, new_parent_entity).ok()
}

/// Put `id` under `parent` as it is: only the hierarchy link changes; the
/// object's stored (parent-relative) transform is not rewritten. For
/// restoring a captured state, whose transform is already relative to the
/// captured parent. An edit uses [`reparent_object`], which keeps the object
/// where it is in the world instead. Returns `false` for an unknown object
/// or parent, or a cycle.
pub(super) fn set_parent(world: &mut World, id: &str, parent: Option<&str>) -> bool {
    let Some(entity) = world.entity_for(id) else {
        return false;
    };
    let parent_entity = match parent {
        Some(parent_id) => match world.entity_for(parent_id) {
            Some(e) => Some(e),
            None => return false,
        },
        None => None,
    };
    if world.parent_of(entity) == parent_entity {
        // Already there; leaving the link alone keeps its sibling order.
        return true;
    }
    world.reparent(entity, parent_entity).is_ok()
}

/// Reorder two sibling objects by swapping their positions. Both must share a
/// parent.
pub fn reorder_object_siblings(world: &mut World, object_id: &str, target_id: &str) -> bool {
    let (Some(entity), Some(target)) = (world.entity_for(object_id), world.entity_for(target_id))
    else {
        return false;
    };
    world.reorder_sibling(entity, target)
}

/// Move an object one step earlier among its siblings. No-op if already first.
pub fn move_object_up(world: &mut World, id: &str) {
    if let Some(entity) = world.entity_for(id) {
        world.move_sibling_up(entity);
    }
}

/// Move an object one step later among its siblings. No-op if already last.
pub fn move_object_down(world: &mut World, id: &str) {
    if let Some(entity) = world.entity_for(id) {
        world.move_sibling_down(entity);
    }
}

/// Whether the object is generated content of a level instance (shown by a
/// `SubLevelDisplayComponent`, or added to an in-memory instance): rebuilt from
/// its source, so it is never saved with the level that shows it, copied, or
/// edited as an ordinary object.
pub fn is_instance_member(world: &World, id: &str) -> bool {
    world
        .entity_for(id)
        .is_some_and(|entity| engine_backend::scene::level_instances::is_member(world, entity))
}

/// Duplicate an object together with everything inside it: a folder's copy
/// holds copies of its contents, nested to any depth, laid out as the
/// originals are (transforms are parent-relative, so the copies sit in the new
/// folder as the originals sit in the old one). Only the top copy is named
/// "(Copy)". A class instance's generated children are rebuilt by the class
/// copy, not copied. What names an object inside names its copy
/// ([`relink_copies`]). Returns the new ID.
pub fn duplicate_object(world: &mut World, id: &str) -> Option<ObjectId> {
    duplicate_objects(world, std::slice::from_ref(&id)).pop()
}

/// [`duplicate_object`] of several objects as one group: what one of them has
/// that names an object in another names its copy too. Returns the new IDs of
/// `ids`, without those that could not be copied.
pub fn duplicate_objects(world: &mut World, ids: &[impl AsRef<str>]) -> Vec<ObjectId> {
    let mut copies = Vec::with_capacity(ids.len());
    let mut copied = Vec::new();
    for id in ids {
        let id = id.as_ref();
        let Some(new_id) = duplicate_one(world, id, None, true) else {
            continue;
        };
        note_copy(world, id, &new_id, &mut copied);
        duplicate_contents(world, id, &new_id, &mut copied);
        copies.push(new_id);
    }
    relink_copies(world, &copied);
    copies
}

/// An object that was copied.
pub(super) struct Copied {
    /// What the original is, or was.
    pub id: ObjectId,
    pub name: String,
    pub copy: ObjectId,
}

fn note_copy(world: &World, id: &str, copy: &str, copied: &mut Vec<Copied>) {
    let name = world.entity_for(id).and_then(|it| world.get::<Name>(it));
    copied.push(Copied {
        id: id.to_owned(),
        name: name.map(|name| name.0.clone()).unwrap_or_default(),
        copy: copy.to_owned(),
    });
}

/// Make the copies name each other: a component of theirs that names one of
/// the originals (a joint the body it holds on to), by id or by name, gets the
/// id of the copy. A name would not do, since the original has it too. What
/// names an object that was not copied keeps naming it.
pub(super) fn relink_copies(world: &mut World, copied: &[Copied]) {
    use std::collections::HashMap;
    let mut by_id: HashMap<String, &str> = HashMap::new();
    let mut by_name: HashMap<String, String> = HashMap::new();
    let mut inside: Vec<Entity> = Vec::new();
    for it in copied {
        let Some(copy) = world.entity_for(&it.copy) else {
            continue;
        };
        by_id.insert(it.id.clone(), &it.copy);
        by_name
            .entry(it.name.clone())
            .or_insert_with(|| it.copy.clone());
        inside.push(copy);
    }
    // What a placed class made is named after its root in both.
    let mut made: Vec<(String, String)> = Vec::new();
    for it in copied {
        let Some(root) = world.entity_for(&it.copy) else {
            continue;
        };
        for child in pulsar_class::world::generated_children(world, root) {
            let Some(child_id) = world.stable_id_of(child) else {
                continue;
            };
            if let Some(rest) = child_id.strip_prefix(it.copy.as_str()) {
                made.push((format!("{}{rest}", it.id), child_id.to_owned()));
            }
            if let Some(name) = world.get::<Name>(child) {
                by_name
                    .entry(name.0.clone())
                    .or_insert_with(|| child_id.to_owned());
            }
            inside.push(child);
        }
    }
    by_id.extend(made.iter().map(|(id, copy)| (id.clone(), copy.as_str())));
    by_name.remove("");
    let renamed = |text: &str| {
        by_id
            .get(text)
            .map(|copy| (*copy).to_owned())
            .or_else(|| by_name.get(text).cloned())
    };
    for object in inside {
        for instance in engine_backend::scene::attachments::instances(world, object) {
            pulsar_world_registry::rename_object_references(world, instance, &renamed);
        }
    }
}

/// Copy the objects inside `source_id` into `copy_id`, recursively.
fn duplicate_contents(world: &mut World, source_id: &str, copy_id: &str, copied: &mut Vec<Copied>) {
    let Some(source) = world.entity_for(source_id) else {
        return;
    };
    let children: Vec<ObjectId> = world
        .children_of(Some(source))
        .into_iter()
        .filter_map(|child| world.stable_id_of(child).map(str::to_string))
        .filter(|child| !super::classes::is_generated_child(world, child))
        .filter(|child| !is_instance_member(world, child))
        .collect();
    for child in children {
        if let Some(child_copy) = duplicate_one(world, &child, Some(copy_id.to_string()), false) {
            note_copy(world, &child, &child_copy, copied);
            duplicate_contents(world, &child, &child_copy, copied);
        }
    }
}

/// Copy one object (not its contents). `parent` places the copy under that
/// object, keeping its own transform; `None` leaves it beside the original.
/// `rename` marks it "(Copy)".
fn duplicate_one(
    world: &mut World,
    id: &str,
    parent: Option<ObjectId>,
    rename: bool,
) -> Option<ObjectId> {
    if super::classes::is_class_root(world, id) {
        if let Some(new_id) = super::classes::duplicate_instance(world, id) {
            if let Some(parent) = parent {
                // Moved as it is: its transform is already relative to a
                // parent of the same shape.
                if let (Some(copy), Some(parent)) =
                    (world.entity_for(&new_id), world.entity_for(&parent))
                {
                    let _ = world.reparent(copy, Some(parent));
                }
            }
            return Some(new_id);
        }
    }
    // A copy of a class's generated child is an ordinary object: its copies
    // drop the slot provenance so it is saved and never mistaken for the
    // class's own.
    let from_generated_child = super::classes::is_generated_child(world, id);
    let source = world.entity_for(id)?;
    let mut obj = entity_to_scene_object_data(world, source);
    obj.id = String::new(); // force auto-assign
    if rename {
        obj.name = format!("{} (Copy)", obj.name);
    }
    obj.children = vec![];
    let parent = parent.or_else(|| obj.parent.clone());
    let new_id = add_object(world, obj, parent);
    if new_id.is_empty() {
        return None;
    }
    let copy = world.entity_for(&new_id)?;
    clear_components(world, &new_id);
    // What a level holds only one of (its sky) is not copied.
    let keep = |world: &World, instance| match engine_backend::scene::level_rules::check_copy(
        world, instance,
    ) {
        Ok(()) => true,
        Err(reason) => {
            tracing::warn!("Not copied with '{id}': {reason}");
            false
        }
    };
    if let Err(error) =
        pulsar_world_registry::duplicate_instances(world, source, copy, keep, !from_generated_child)
    {
        tracing::error!("Could not copy the components of '{id}': {error}");
    }
    Some(new_id)
}

/// Whether `parent` may be reparented under `new_parent` without a cycle. Kept
/// public for callers that want to validate before issuing a command.
pub fn can_reparent(world: &World, id: &str, new_parent: Option<&str>) -> bool {
    let Some(entity) = world.entity_for(id) else {
        return false;
    };
    let mut cursor = new_parent.and_then(|p| world.entity_for(p));
    if new_parent.is_some() && cursor.is_none() {
        return false;
    }
    while let Some(current) = cursor {
        if current == entity {
            return false;
        }
        cursor = world.parent_of(current);
    }
    true
}

/// Spawn `obj` exactly as stored -- id, parent, transform, visibility, type and
/// the raw render props -- without running component hydration. The caller
/// attaches components afterwards. Used to rebuild a scene from a snapshot.
pub(super) fn spawn_raw(world: &mut World, obj: &SceneObjectData) -> Result<Entity, String> {
    spawn_as(world, obj, Some(obj.id.clone()))
}

/// [`spawn_raw`] under a new id, which the world chooses: a paste's copy.
pub(super) fn spawn_new(world: &mut World, obj: &SceneObjectData) -> Result<Entity, String> {
    spawn_as(world, obj, None)
}

fn spawn_as(
    world: &mut World,
    obj: &SceneObjectData,
    stable_id: Option<String>,
) -> Result<Entity, String> {
    let parent = match &obj.parent {
        Some(parent_id) => Some(world.entity_for(parent_id).ok_or_else(|| {
            format!(
                "object '{}' references unknown parent '{parent_id}'",
                obj.id
            )
        })?),
        None => None,
    };
    let entity = world
        .spawn_object(SpawnObject {
            stable_id,
            name: obj.name.clone(),
            parent,
            transform: (&obj.transform).into(),
            visibility: WorldVisibility {
                visible: obj.visible,
                locked: obj.locked,
            },
            object_type: obj.object_type,
        })
        .map_err(|e| e.to_string())?;
    if let Some(mut render_props) = world.get_mut::<RenderProps>(entity) {
        render_props.props = obj.props.clone();
    }
    Ok(entity)
}
