//! The live scene as a collaboration backend ([`engine_collaboration::SceneBackend`]).
//!
//! The collaboration adapter works on whole object nodes (the object's data
//! plus its component records, as JSON); this is where a node meets the
//! SceneDB world. A write changes only what differs from the live object, so
//! a remote move rewrites a transform and nothing else: a component keeps its
//! entity unless its class, id or place changed.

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

/// Write `node` into the world: spawn the object, or change what differs.
pub fn write_node(world: &mut World, id: &str, node: &Value) -> Result<(), String> {
    let mut object_json = node.clone();
    let components: Vec<ComponentInstance> = match object_json.as_object_mut().and_then(|m| m.remove("components")) {
        Some(c) => serde_json::from_value(c).map_err(|e| format!("components: {e}"))?,
        None => Vec::new(),
    };
    // `children` is filled in on read and required by the type, never stored in a node.
    if let Some(map) = object_json.as_object_mut() {
        map.entry("children").or_insert_with(|| Value::Array(Vec::new()));
    }
    let object: SceneObjectData = serde_json::from_value(object_json).map_err(|e| format!("object: {e}"))?;
    if object.id != id {
        return Err("node id differs from its key".into());
    }
    match world.entity_for(id) {
        None => {
            objects::spawn_raw(world, &object)?;
        }
        Some(_) => {
            let live = objects::get_object(world, id).ok_or("object vanished")?;
            if live.parent != object.parent {
                // A plain reparent: the node's transform is already relative to the new parent.
                objects::set_parent(world, id, object.parent.as_deref());
            }
            let same = live.name == object.name
                && live.visible == object.visible
                && live.locked == object.locked
                && live.props == object.props
                && serde_json::to_value(&live.transform).ok() == serde_json::to_value(&object.transform).ok();
            if !same && !objects::update_object(world, object) {
                return Err("the object was refused".into());
            }
        }
    }
    sync_components(world, id, &components)
}

fn sync_components(world: &mut World, id: &str, want: &[ComponentInstance]) -> Result<(), String> {
    let have = super::components::get_components(world, id);
    let key = |c: &ComponentInstance| {
        (
            c.class_name.clone(),
            c.data.get(pulsar_world_registry::instances::INSTANCE_ID_KEY).cloned(),
        )
    };
    let same_shape = have.len() == want.len() && have.iter().zip(want).all(|(h, w)| key(h) == key(w));
    let Some(owner) = world.entity_for(id) else {
        return Err("object vanished".into());
    };
    if !same_shape {
        return pulsar_world_registry::replace_records(world, owner, want).map(drop).map_err(|e| e.to_string());
    }
    let instances = attach::instances(world, owner);
    for ((h, w), instance) in have.iter().zip(want).zip(instances) {
        if h.data != w.data {
            pulsar_world_registry::write_record_value(world, instance, w).map_err(|e| e.to_string())?;
        }
        if h.enabled != w.enabled {
            attach::set_enabled(world, instance, w.enabled);
        }
    }
    Ok(())
}

impl SceneBackend for LiveScene {
    fn ids(&self) -> Vec<String> {
        let scene = self.scene.read_recursive();
        let world = &scene.world;
        objects::get_all_objects(world)
            .into_iter()
            .filter(|o| world.entity_for(&o.id).is_some_and(|e| replicable(world, e)))
            .map(|o| o.id)
            .collect()
    }

    fn read(&self, id: &str) -> Option<Value> {
        node_of(&self.scene.read_recursive().world, id)
    }

    fn children(&self, id: &str) -> Vec<String> {
        let scene = self.scene.read_recursive();
        let world = &scene.world;
        objects::get_children(world, id)
            .into_iter()
            .filter(|c| world.entity_for(c).is_some_and(|e| replicable(world, e)))
            .collect()
    }

    fn write(&mut self, id: &str, node: &Value) -> Result<(), String> {
        let mut scene = self.scene.write();
        write_node(&mut scene.world, id, node).inspect_err(|reason| {
            tracing::warn!(object = id, "a collaborative edit could not be written: {reason}");
        })
    }

    fn remove(&mut self, id: &str) -> bool {
        objects::remove_object(&mut self.scene.write().world, id)
    }

    fn clear(&mut self) {
        objects::clear(&mut self.scene.write().world);
    }

    fn len(&self) -> usize {
        let scene = self.scene.read_recursive();
        scene.world.query::<&engine_backend::scene::StableId>().count()
    }
}

impl LiveScene {
    /// Run `f` with read access to the world.
    pub fn with_world<R>(&self, f: impl FnOnce(&World) -> R) -> R {
        f(&self.scene.read_recursive().world)
    }

    /// Run `f` with write access to the world.
    pub fn with_world_mut<R>(&self, f: impl FnOnce(&mut World) -> R) -> R {
        f(&mut self.scene.write().world)
    }
}
