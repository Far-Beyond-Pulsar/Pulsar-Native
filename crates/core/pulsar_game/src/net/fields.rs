//! What an object says of itself besides where it is: the replicated
//! variables of its class and the replicated properties of its components.
//! The server's side reads them and notices what changed; the client's side
//! of properties writes them.

use std::collections::HashMap;
use std::sync::Arc;

use engine_backend::scene::SceneWorldExt;
use pulsar_reflection::RUNTIME_TYPE_REGISTRY;
use pulsar_scenedb::stream::FrameKey;
use pulsar_scenedb::{Entity, World};
use pulsar_script_runtime::{same_value, write_value, WireEntity};
use pulsar_script_vm::{Module, ReplicateTo, Value};
use pulsar_world_registry::pulsar_scene_model::attachments;
use pulsar_world_registry::ComponentWatch;

use super::protocol::MAX_CALL;
use super::Lanes;
use crate::scripting::remote::RemoteCall;
use crate::scripting::ScriptDriver;

/// The number of an object's transform, where it is not in the grid.
pub(super) const PLACE: u16 = 0x7FFF;
/// Properties go by the numbers from here on, variables by those below
/// [`PLACE`].
const PROPERTIES: u16 = 0x8000;
/// The longest value that is sent.
const MAX_VALUE: usize = 16 * 1024;

/// Whether `field` is a component's property.
pub(super) fn is_property(field: u16) -> bool {
    field >= PROPERTIES
}

/// A transform as a value: what it is relative to, the position as it is, each
/// angle in 16 bits, and the scale unless it is 1.
pub(super) fn write_place(frame: FrameKey, lanes: &Lanes) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(50);
    bytes.extend_from_slice(&frame.0.to_le_bytes());
    for position in &lanes[..3] {
        bytes.extend_from_slice(&position.to_le_bytes());
    }
    for degrees in &lanes[3..6] {
        let turn = (degrees / 360.0).rem_euclid(1.0) * 65536.0;
        bytes.extend_from_slice(&(turn.round() as u32 as u16).to_le_bytes());
    }
    if lanes[6..] != [1.0; 3] {
        for scale in &lanes[6..] {
            bytes.extend_from_slice(&(*scale as f32).to_le_bytes());
        }
    }
    bytes
}

/// The transform in `bytes`; `None` when it is none.
pub(super) fn read_place(bytes: &[u8]) -> Option<(FrameKey, Lanes)> {
    let (frame, bytes) = bytes.split_first_chunk()?;
    let frame = FrameKey(u64::from_le_bytes(*frame));
    let mut lanes = [1.0; 9];
    let (head, scale) = bytes.split_at_checked(30)?;
    for (lane, bytes) in lanes.iter_mut().zip(head[..24].chunks_exact(8)) {
        *lane = f64::from_le_bytes(bytes.try_into().ok()?);
    }
    for (lane, bytes) in lanes[3..].iter_mut().zip(head[24..].chunks_exact(2)) {
        let turn = f64::from(u16::from_le_bytes(bytes.try_into().ok()?)) / 65536.0;
        *lane = (turn + 0.5).fract() * 360.0 - 180.0;
    }
    if scale.len() == 12 {
        for (lane, bytes) in lanes[6..].iter_mut().zip(scale.chunks_exact(4)) {
            *lane = f64::from(f32::from_le_bytes(bytes.try_into().ok()?));
        }
    }
    let usable = matches!(scale.len(), 0 | 12) && lanes.iter().all(|lane| lane.is_finite());
    usable.then_some((frame, lanes))
}

/// A replicated property of one of an object's components.
struct Property {
    field: u16,
    instance: Entity,
    class: String,
    name: &'static str,
    /// As it was last said. A component may change every frame while its
    /// replicated properties do not.
    said: Option<Vec<u8>>,
}

/// The replicated properties of `object`'s components. Both sides number them
/// by what they are called, so a component only one of them has does no harm.
fn properties(world: &World, object: Entity) -> Vec<Property> {
    let mut found = Vec::new();
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for instance in attachments::instances(world, object) {
        let Some(meta) = attachments::meta(world, instance) else {
            continue;
        };
        let count = counts.entry(meta.class_name.as_str()).or_insert(0);
        let ordinal = std::mem::replace(count, *count + 1);
        let Some(value) = pulsar_world_registry::instance_engine_class(world, instance) else {
            continue;
        };
        for property in value.get_properties().into_iter().filter(|p| p.replicated) {
            let name = format!("{}#{ordinal}/{}", meta.class_name, property.name);
            let hash = name.bytes().fold(0x811C_9DC5u32, |hash, byte| {
                (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
            });
            let field = PROPERTIES | (hash ^ (hash >> 15)) as u16;
            if found.iter().any(|known: &Property| known.field == field) {
                tracing::error!(%name, "Two properties share a number; this one does not replicate");
                continue;
            }
            found.push(Property {
                field,
                instance,
                class: meta.class_name.clone(),
                name: property.name,
                said: None,
            });
        }
    }
    found
}

/// The property's value as bytes.
fn read_property(world: &World, property: &Property) -> Option<Vec<u8>> {
    let value = pulsar_world_registry::instance_engine_class(world, property.instance)?;
    let metadata = value
        .get_properties()
        .into_iter()
        .find(|p| p.name == property.name)?;
    let value = (metadata.getter)(value);
    let json = RUNTIME_TYPE_REGISTRY.serialize_json_for_any(&*value).ok()?;
    serde_json::to_vec(&json).ok()
}

/// Give a component of `object` the server's value of property `field`.
pub(super) fn write_property(world: &mut World, object: Entity, field: u16, bytes: &[u8]) {
    let mut all = properties(world, object).into_iter();
    let Some(property) = all.find(|property| property.field == field) else {
        tracing::debug!(field, "The server has a component this object lacks");
        return;
    };
    let typed = serde_json::from_slice(bytes).ok().and_then(|json| {
        let value = pulsar_world_registry::instance_engine_class(world, property.instance)?;
        let mut properties = value.get_properties().into_iter();
        let metadata = properties.find(|p| p.name == property.name)?;
        RUNTIME_TYPE_REGISTRY
            .deserialize_json_for_type(metadata.type_info, json)
            .ok()
    });
    let Some(typed) = typed else {
        tracing::warn!(class = %property.class, name = property.name, "Unreadable property");
        return;
    };
    let _ = pulsar_world_registry::set_world_component_property(
        &property.class,
        world,
        property.instance,
        property.name,
        typed,
    );
}

/// The replicated variables of an object's class.
struct Variables {
    module: Arc<Module>,
    /// As they were last said, in the order of `Module::replicated`.
    said: Vec<Option<Value>>,
}

/// What a server's object says, and said last.
#[derive(Default)]
pub(super) struct Fields {
    variables: Option<Variables>,
    properties: Vec<Property>,
}

/// One value to tell.
pub(super) struct Said {
    pub field: u16,
    pub to: ReplicateTo,
    pub bytes: Vec<u8>,
}

/// Follows the components whose properties replicate.
pub(super) type PropertyWatch = ComponentWatch<Entity>;

impl Fields {
    /// Start to follow `object`. Everything is said at the first look.
    pub fn new(
        world: &World,
        driver: Option<&ScriptDriver>,
        object: Entity,
        watch: &mut PropertyWatch,
    ) -> Self {
        let module = driver.and_then(|driver| module_of(driver, object));
        let variables = module
            .filter(|module| !module.replicated.is_empty())
            .map(|module| Variables {
                said: vec![None; module.replicated.len()],
                module: module.clone(),
            });
        let properties = properties(world, object);
        for property in &properties {
            if !watch.is_watching(&property.instance) {
                watch.watch_class(world, property.instance, property.instance, &property.class);
            }
        }
        Self {
            variables,
            properties,
        }
    }

    /// The owner is another player: what only they get is said again.
    pub fn change_owner(&mut self) {
        let Some(variables) = &mut self.variables else {
            return;
        };
        let replicated = variables.module.replicated.iter();
        for (said, replicated) in variables.said.iter_mut().zip(replicated) {
            if replicated.to == ReplicateTo::Owner {
                *said = None;
            }
        }
    }

    pub fn unwatch(&self, watch: &mut PropertyWatch) {
        for property in &self.properties {
            watch.unwatch(&property.instance);
        }
    }

    /// The variables that changed since the last look.
    pub fn changed_variables(
        &mut self,
        driver: &ScriptDriver,
        object: Entity,
        name: &dyn Fn(Entity, &mut dyn FnMut(WireEntity<'_>)),
        mut say: impl FnMut(Said),
    ) {
        let (Some(variables), Some(module), Some(instance)) = (
            &mut self.variables,
            module_of(driver, object),
            driver.instance_of(object),
        ) else {
            return;
        };
        if !Arc::ptr_eq(module, &variables.module) {
            // The class was reloaded: everything is said again.
            variables.said = vec![None; module.replicated.len()];
            variables.module = module.clone();
        }
        for (place, replicated) in module.replicated.iter().enumerate() {
            let said = &mut variables.said[place];
            let now = driver.runtime().variable_at(instance, replicated.variable);
            let Some(now) = now.filter(|now| !said.as_ref().is_some_and(|s| same_value(s, now)))
            else {
                continue;
            };
            *said = Some(now.clone());
            let mut bytes = Vec::new();
            if let Err(error) = write_value(now, name, &mut bytes) {
                tracing::error!(class = %module.name, "A variable cannot be sent: {error}");
            } else if fits(&bytes, &module.name) {
                say(Said {
                    field: place as u16,
                    to: replicated.to,
                    bytes,
                });
            }
        }
    }

    /// The properties of the component `instance` that changed since they
    /// were last said, or all of them (`None`).
    pub fn properties_of(
        &mut self,
        world: &World,
        instance: Option<Entity>,
        mut say: impl FnMut(Said),
    ) {
        let of = |p: &&mut Property| instance.is_none_or(|of| p.instance == of);
        for property in self.properties.iter_mut().filter(of) {
            let Some(bytes) = read_property(world, property) else {
                continue;
            };
            if instance.is_some() && property.said.as_ref() == Some(&bytes) {
                continue;
            }
            property.said = Some(bytes.clone());
            if fits(&bytes, &property.class) {
                say(Said {
                    field: property.field,
                    to: ReplicateTo::Everyone,
                    bytes,
                });
            }
        }
    }
}

/// The arguments of `call`, for the machine it runs on. `number` is what an
/// object goes by there.
pub(super) fn write_args(
    world: &World,
    call: &RemoteCall,
    number: impl Fn(Entity) -> Option<u32>,
) -> Option<Vec<u8>> {
    let name = |entity: Entity, put: &mut dyn FnMut(WireEntity<'_>)| {
        name_of(world, number(entity), entity, put);
    };
    let mut args = Vec::new();
    for value in &call.args {
        if let Err(error) = write_value(value, &name, &mut args) {
            tracing::error!(function = %call.function, "Not called elsewhere: {error}");
            return None;
        }
    }
    if args.len() > MAX_CALL {
        tracing::error!(function = %call.function, length = args.len(), most = MAX_CALL, "Not called elsewhere: the arguments are too long");
        return None;
    }
    Some(args)
}

fn fits(bytes: &[u8], class: &str) -> bool {
    let fits = bytes.len() <= MAX_VALUE;
    if !fits {
        tracing::error!(%class, length = bytes.len(), most = MAX_VALUE, "A value is too long to replicate");
    }
    fits
}

/// What `object`'s class replicates ([`crate::scripting::replicated_schema`]),
/// 0 for an object without one.
pub(super) fn schema_of(driver: Option<&ScriptDriver>, object: Entity) -> u32 {
    driver
        .and_then(|driver| module_of(driver, object))
        .map_or(0, |module| crate::scripting::replicated_schema(module))
}

pub(super) fn module_of(driver: &ScriptDriver, object: Entity) -> Option<&Arc<Module>> {
    driver.runtime().module_of(driver.instance_of(object)?)
}

/// What clients call `entity`.
pub(super) fn name_of(
    world: &World,
    number: Option<u32>,
    entity: Entity,
    put: &mut dyn FnMut(WireEntity<'_>),
) {
    let id = world.is_alive(entity).then(|| world.stable_id_of(entity));
    put(match (number, id.flatten()) {
        (Some(number), _) => WireEntity::Numbered(number),
        (None, Some(id)) => WireEntity::Named(id),
        (None, None) => WireEntity::Nothing,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_arrives_as_it_was() {
        for scale in [[1.0; 3], [2.0, 0.5, 1.0]] {
            let [x, y, z] = scale;
            let lanes = [1.0e7, -2.5, 0.125, 90.0, -45.0, 179.0, x, y, z];
            let bytes = write_place(FrameKey(7), &lanes);
            let (frame, read) = read_place(&bytes).expect("it is one");
            assert_eq!(frame, FrameKey(7));
            let near = lanes.iter().zip(&read).all(|(a, b)| (a - b).abs() < 0.01);
            assert!(near, "{read:?}");
            assert!(read_place(&bytes[1..]).is_none());
        }
        assert!(read_place(&[0xFF; 38]).is_none(), "no number");
    }
}
