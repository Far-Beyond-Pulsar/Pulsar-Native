//! The live scene as a collaboration backend ([`engine_collaboration::SceneBackend`]).
//!
//! The collaboration adapter works on whole object nodes (the object's data
//! plus its component records, as JSON); this is where a node meets the
//! SceneDB world. A write changes only what differs from the live object, so
//! a remote move rewrites a transform and nothing else: a component keeps its
//! entity unless its class, id or place changed.
//!
//! The comparison ([`plan_node`]) needs only the scene's read lock. A node
//! that only moved its object is written under that same lock
//! ([`move_planned`]): a transform is shared-written, so a remote move runs
//! beside the frame. Everything else holds the write lock for the differences
//! ([`write_planned`]).

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{attachments as attach, SceneWorldExt as _, SharedScene};
use engine_collaboration::SceneBackend;
use pulsar_scenedb::{Entity, World};
use serde_json::Value;

use super::objects;
use super::{ComponentInstance, SceneObjectData};

/// The scene every editor of this process shows, as a backend.
#[derive(Clone)]
pub struct LiveScene {
    scene: SharedScene,
}

impl LiveScene {
    pub fn new(scene: SharedScene) -> Self {
        LiveScene { scene }
    }
}

/// Objects that are part of the scene's content. A placed class's generated
/// children and a level instance's members are derived from something else
/// that is replicated, never replicated themselves.
fn replicable(world: &World, entity: Entity) -> bool {
    !pulsar_class::world::is_generated_child(world, entity)
        && !engine_backend::scene::level_instances::is_member(world, entity)
}

/// The node of `id` as the collaboration adapter sees it.
pub fn node_of(world: &World, id: &str) -> Option<Value> {
    profiling::profile_scope!("collab::scene::node_of");
    let entity = world.entity_for(id)?;
    if !replicable(world, entity) {
        return None;
    }
    let data = objects::scene_object_data(world, entity, &[]);
    let mut node = serde_json::to_value(&data).ok()?;
    let map = node.as_object_mut()?;
    map.remove("children");
    let records = super::components::get_components(world, id);
    map.insert("components".into(), serde_json::to_value(records).ok()?);
    Some(node)
}

/// What writing a node changes, worked out from a `&World` so the costly part
/// (encoding the object and every component to compare them) runs under the
/// scene's read lock, beside the frame's reads. The write lock is then held
/// only for what differs.
pub struct NodePlan {
    /// [`World::revision`] the comparison was made at.
    revision: u64,
    object: SceneObjectData,
    object_change: ObjectChange,
    components: Vec<ComponentInstance>,
    component_change: ComponentChange,
}

#[derive(Clone, Copy)]
enum ObjectChange {
    Spawn,
    Existing { reparent: bool, fields: Fields },
}

/// Which of an existing object's own fields differ.
#[derive(Clone, Copy)]
enum Fields {
    None,
    /// Only the transform: one component is written, and only its watchers
    /// hear of it.
    Transform,
    Several,
}

enum ComponentChange {
    /// The records differ in class, id, place or number.
    Replace,
    /// Same shape: (index, data differs, enabled differs) for each record that does.
    Patch(Vec<(usize, bool, bool)>),
}

/// Write `node` into the world: spawn the object, or change what differs, as
/// [`plan_node`] found it under the read lock. If anything was written to the
/// world since, it is compared again here, so a plan is never applied to a
/// world it was not made from.
pub fn write_planned(
    world: &mut World,
    id: &str,
    node: &Value,
    plan: NodePlan,
) -> Result<(), String> {
    // Revision 0: no change tracker (or an untouched world), so nothing to compare.
    let current = plan.revision != 0 && plan.revision == world.revision();
    let plan = if current {
        plan
    } else {
        plan_node(world, id, node)?
    };
    apply_plan(world, id, plan)
}

impl NodePlan {
    /// Whether writing it changes nothing but an existing object's transform.
    fn only_moves(&self) -> bool {
        matches!(
            self.object_change,
            ObjectChange::Existing {
                reparent: false,
                fields: Fields::None | Fields::Transform
            }
        ) && matches!(&self.component_change, ComponentChange::Patch(differs) if differs.is_empty())
    }
}

/// Write `plan` under a read lock if all it does is move its object. `None`
/// when it needs the write lock ([`write_planned`]).
pub fn move_planned(
    world: &World,
    id: &str,
    node: &Value,
    plan: &NodePlan,
) -> Option<Result<objects::Moved, String>> {
    let replanned;
    let plan = if plan.revision != 0 && plan.revision == world.revision() {
        plan
    } else {
        // Other shared writers may still be moving things; nothing else can
        // change while this read lock is held.
        replanned = plan_node(world, id, node).ok()?;
        &replanned
    };
    if !plan.only_moves() {
        return None;
    }
    if !matches!(
        plan.object_change,
        ObjectChange::Existing {
            fields: Fields::Transform,
            ..
        }
    ) {
        return Some(Ok(objects::Moved::default()));
    }
    profiling::profile_scope!("collab::scene::move_node");
    let t = &plan.object.transform;
    if objects::validate_transform(t).is_err() {
        return Some(Err("the object was refused".into()));
    }
    Some(Ok(objects::move_object(
        world,
        id,
        Some(t.position),
        Some(t.rotation),
        Some(t.scale),
    )))
}

/// Compare `node` with the world, changing nothing.
pub fn plan_node(world: &World, id: &str, node: &Value) -> Result<NodePlan, String> {
    profiling::profile_scope!("collab::scene::plan_node");
    let revision = world.revision();
    let mut object_json = node.clone();
    let components: Vec<ComponentInstance> = match object_json
        .as_object_mut()
        .and_then(|m| m.remove("components"))
    {
        Some(c) => serde_json::from_value(c).map_err(|e| format!("components: {e}"))?,
        None => Vec::new(),
    };
    // `children` is filled in on read and required by the type, never stored in a node.
    if let Some(map) = object_json.as_object_mut() {
        map.entry("children")
            .or_insert_with(|| Value::Array(Vec::new()));
    }
    let object: SceneObjectData =
        serde_json::from_value(object_json).map_err(|e| format!("object: {e}"))?;
    if object.id != id {
        return Err("node id differs from its key".into());
    }
    let (object_change, component_change) = match world.entity_for(id) {
        None => {
            let change = if components.is_empty() {
                ComponentChange::Patch(Vec::new())
            } else {
                ComponentChange::Replace
            };
            (ObjectChange::Spawn, change)
        }
        Some(_) => {
            let live = objects::get_object(world, id).ok_or("object vanished")?;
            let others_same = live.name == object.name
                && live.visible == object.visible
                && live.locked == object.locked
                && live.props == object.props;
            let moved = serde_json::to_value(&live.transform).ok()
                != serde_json::to_value(&object.transform).ok();
            let fields = match (others_same, moved) {
                (true, false) => Fields::None,
                (true, true) => Fields::Transform,
                (false, _) => Fields::Several,
            };
            let reparent = live.parent != object.parent;
            (
                ObjectChange::Existing { reparent, fields },
                compare_components(world, id, &components),
            )
        }
    };
    Ok(NodePlan {
        revision,
        object,
        object_change,
        components,
        component_change,
    })
}

/// Write what `plan` found. The world must be as it was compared.
fn apply_plan(world: &mut World, id: &str, plan: NodePlan) -> Result<(), String> {
    profiling::profile_scope!("collab::scene::write_node");
    let NodePlan {
        object,
        object_change,
        components,
        component_change,
        ..
    } = plan;
    match object_change {
        ObjectChange::Spawn => {
            objects::spawn_raw(world, &object)?;
        }
        ObjectChange::Existing { reparent, fields } => {
            if reparent {
                // A plain reparent: the node's transform is already relative to the new parent.
                objects::set_parent(world, id, object.parent.as_deref());
            }
            match fields {
                Fields::None => {}
                Fields::Transform => {
                    let t = object.transform;
                    // Checked first: `false` from `set_transform` also means "no change".
                    objects::validate_transform(&t).map_err(|_| "the object was refused")?;
                    objects::set_transform(
                        world,
                        id,
                        Some(t.position),
                        Some(t.rotation),
                        Some(t.scale),
                    );
                }
                Fields::Several => {
                    if !objects::update_object(world, object) {
                        return Err("the object was refused".into());
                    }
                }
            }
        }
    }
    sync_components(world, id, &components, component_change)
}

fn compare_components(world: &World, id: &str, want: &[ComponentInstance]) -> ComponentChange {
    profiling::profile_scope!("collab::scene::compare_components");
    let have = super::components::get_components(world, id);
    let key = |c: &ComponentInstance| {
        (
            c.class_name.clone(),
            c.data
                .get(pulsar_world_registry::instances::INSTANCE_ID_KEY)
                .cloned(),
        )
    };
    let same_shape =
        have.len() == want.len() && have.iter().zip(want).all(|(h, w)| key(h) == key(w));
    if !same_shape {
        return ComponentChange::Replace;
    }
    let differs = have
        .iter()
        .zip(want)
        .enumerate()
        .map(|(i, (h, w))| (i, h.data != w.data, h.enabled != w.enabled))
        .filter(|(_, data, enabled)| *data || *enabled)
        .collect();
    ComponentChange::Patch(differs)
}

fn sync_components(
    world: &mut World,
    id: &str,
    want: &[ComponentInstance],
    change: ComponentChange,
) -> Result<(), String> {
    profiling::profile_scope!("collab::scene::sync_components");
    let Some(owner) = world.entity_for(id) else {
        return Err("object vanished".into());
    };
    let differs = match change {
        ComponentChange::Replace => {
            return pulsar_world_registry::replace_records(world, owner, want)
                .map(drop)
                .map_err(|e| e.to_string());
        }
        ComponentChange::Patch(differs) => differs,
    };
    if differs.is_empty() {
        return Ok(());
    }
    let instances = attach::instances(world, owner);
    for (i, data, enabled) in differs {
        let (Some(w), Some(&instance)) = (want.get(i), instances.get(i)) else {
            return Err("component vanished".into());
        };
        if data {
            pulsar_world_registry::write_record_value(world, instance, w)
                .map_err(|e| e.to_string())?;
        }
        if enabled {
            attach::set_enabled(world, instance, w.enabled);
        }
    }
    Ok(())
}

impl SceneBackend for LiveScene {
    fn ids(&self) -> Vec<String> {
        let scene = self.scene.read_recursive_traced();
        let world = &scene.world;
        objects::get_all_objects(world)
            .into_iter()
            .filter(|o| {
                world
                    .entity_for(&o.id)
                    .is_some_and(|e| replicable(world, e))
            })
            .map(|o| o.id)
            .collect()
    }

    fn read(&self, id: &str) -> Option<Value> {
        node_of(&self.scene.read_recursive_traced().world, id)
    }

    fn children(&self, id: &str) -> Vec<String> {
        let scene = self.scene.read_recursive_traced();
        let world = &scene.world;
        objects::get_children(world, id)
            .into_iter()
            .filter(|c| world.entity_for(c).is_some_and(|e| replicable(world, e)))
            .collect()
    }

    fn write(&mut self, id: &str, node: &Value) -> Result<(), String> {
        self.plan_write(id, node)
            .and_then(|plan| {
                if let Some(moved) = self.with_world(|w| move_planned(w, id, node, &plan)) {
                    return moved.map(drop);
                }
                write_planned(&mut self.scene.write_traced().world, id, node, plan)
            })
            .inspect_err(|reason| {
                tracing::warn!(
                    object = id,
                    "a collaborative edit could not be written: {reason}"
                );
            })
    }

    fn remove(&mut self, id: &str) -> bool {
        objects::remove_object(&mut self.scene.write_traced().world, id)
    }

    fn clear(&mut self) {
        objects::clear(&mut self.scene.write_traced().world);
    }

    fn siblings(&self, id: &str) -> Vec<String> {
        siblings_of(&self.scene.read_recursive_traced().world, id)
    }

    fn place(&mut self, id: &str, after: Option<&str>) -> Result<(), String> {
        place_after(&mut self.scene.write_traced().world, id, after)
    }

    fn order_hash(&self) -> u64 {
        order_hash(&self.scene.read_recursive_traced().world)
    }

    fn plugin_apply(&mut self, id: &str, kind: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        self.with_world_mut(|world| apply_shared(world, id, kind, data))
    }

    fn plugin_state(&self) -> Vec<(String, String, Vec<u8>)> {
        self.with_world(|world| {
            crate::extend::shared_edits()
                .flat_map(|edits| {
                    (edits.state)(world)
                        .into_iter()
                        .map(|(id, data)| (id, edits.id.to_string(), data))
                })
                .collect()
        })
    }

    fn len(&self) -> usize {
        let scene = self.scene.read_recursive_traced();
        scene
            .world
            .query::<&engine_backend::scene::StableId>()
            .count()
    }
}

impl LiveScene {
    /// Run `f` with read access to the world.
    pub fn with_world<R>(&self, f: impl FnOnce(&World) -> R) -> R {
        f(&self.scene.read_recursive_traced().world)
    }

    /// [`Self::with_world`] that gives up after `wait`, like
    /// [`Self::try_with_world_mut`].
    pub fn try_with_world<R>(
        &self,
        wait: std::time::Duration,
        f: impl FnOnce(&World) -> R,
    ) -> Option<R> {
        let scene = self.scene.try_read_recursive_for(wait)?;
        Some(f(&scene.world))
    }

    /// Compare `node` with the world under the read lock; see [`write_planned`].
    pub fn plan_write(&self, id: &str, node: &Value) -> Result<NodePlan, String> {
        self.with_world(|world| plan_node(world, id, node))
    }

    /// [`Self::with_world_mut`] that gives up after `wait` instead of blocking
    /// (the renderer holds the scene every frame): `None` when it could not
    /// get the lock.
    pub fn try_with_world_mut<R>(
        &self,
        wait: std::time::Duration,
        f: impl FnOnce(&mut World) -> R,
    ) -> Option<R> {
        let mut scene = self.scene.try_write_for_traced(wait)?;
        Some(f(&mut scene.world))
    }

    /// Run `f` with write access to the world.
    pub fn with_world_mut<R>(&self, f: impl FnOnce(&mut World) -> R) -> R {
        f(&mut self.scene.write_traced().world)
    }
}

/// Hand a plugin's shared change to the plugin that made it.
pub fn apply_shared(
    world: &mut World,
    id: &str,
    kind: &str,
    data: &[u8],
) -> Result<Vec<u8>, String> {
    let edits = crate::extend::shared_edits()
        .find(|edits| edits.id == kind)
        .ok_or_else(|| format!("no plugin here takes '{kind}' edits"))?;
    (edits.apply)(world, id, data)
}

// ---- sibling order ----------------------------------------------------------------

/// The replicable siblings of `id` (same parent, or the roots), in order, `id` included.
pub fn siblings_of(world: &World, id: &str) -> Vec<String> {
    profiling::profile_scope!("collab::scene::siblings_of");
    let Some(entity) = world.entity_for(id) else {
        return Vec::new();
    };
    world
        .children_of(world.parent_of(entity))
        .into_iter()
        .filter(|e| replicable(world, *e))
        .filter_map(|e| world.stable_id_of(e).map(str::to_string))
        .collect()
}

/// Put `id` right after its sibling `after` (first among its siblings when
/// `None`). Sibling order is the `SiblingIndex` of each object; two of them
/// swap values, so moving by `n` places is `n` adjacent swaps and no value is
/// invented.
pub fn place_after(world: &mut World, id: &str, after: Option<&str>) -> Result<(), String> {
    profiling::profile_scope!("collab::scene::place_after");
    let entity = world.entity_for(id).ok_or("no such object")?;
    let list = world.children_of(world.parent_of(entity));
    let from = list
        .iter()
        .position(|e| *e == entity)
        .ok_or("object not in its parent")?;
    let to = match after {
        None => 0,
        Some(a) => {
            let target = world.entity_for(a).ok_or("no such sibling")?;
            let at = list
                .iter()
                .position(|e| *e == target)
                .ok_or("not a sibling")?;
            if at < from {
                at + 1
            } else {
                at
            }
        }
    };
    let mut cur = from;
    while cur > to {
        world.reorder_sibling(entity, list[cur - 1]);
        cur -= 1;
    }
    while cur < to {
        world.reorder_sibling(entity, list[cur + 1]);
        cur += 1;
    }
    Ok(())
}

/// [`node_of`] as a capture needs it: with the sibling it follows, so a
/// change of order is a difference between two captures. `cache` holds the
/// sibling lists already read (one scan per parent, not per object).
pub fn capture_node(
    world: &World,
    id: &str,
    cache: &mut std::collections::HashMap<Option<Entity>, Vec<String>>,
) -> Option<Value> {
    let mut node = node_of(world, id)?;
    let entity = world.entity_for(id)?;
    let parent = world.parent_of(entity);
    let sibs = cache.entry(parent).or_insert_with(|| {
        world
            .children_of(parent)
            .into_iter()
            .filter(|e| replicable(world, *e))
            .filter_map(|e| world.stable_id_of(e).map(str::to_string))
            .collect()
    });
    let at = sibs.iter().position(|s| s == id)?;
    node.as_object_mut()?.insert(
        engine_collaboration::adapter::SIBLING_AFTER.into(),
        at.checked_sub(1)
            .map_or(Value::Null, |p| Value::String(sibs[p].clone())),
    );
    Some(node)
}

/// A hash of every parent's child order (replicable objects), one pass.
pub fn order_hash(world: &World) -> u64 {
    profiling::profile_scope!("collab::scene::order_hash");
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for object in objects::get_all_objects(world) {
        let kids: Vec<&String> = object
            .children
            .iter()
            .filter(|c| world.entity_for(c).is_some_and(|e| replicable(world, e)))
            .collect();
        if kids.len() > 1 {
            object.id.hash(&mut h);
            kids.hash(&mut h);
        }
    }
    let roots: Vec<String> = objects::get_root_objects(world)
        .into_iter()
        .map(|o| o.id)
        .filter(|c| world.entity_for(c).is_some_and(|e| replicable(world, e)))
        .collect();
    if roots.len() > 1 {
        roots.hash(&mut h);
    }
    h.finish()
}
