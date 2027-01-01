//! Every registered world component, visible to scripts.
//!
//! Registers each [`WorldComponentRegistration`](crate::WorldComponentRegistration)
//! with the script VM under its class name (so `Class&` references,
//! `Class::of` and `Class::exists` work), plus natives for its reflected
//! properties and methods:
//!
//! - `Class::get_<property>(Class&) -> T` and
//!   `Class::set_<property>(Class&, T)`,
//! - `Class::<method>(Class&, ..) -> ..`,
//!
//! for every property and method whose types scripts can represent. They
//! read and write the live component through the same bridge the
//! properties panel uses, so writes reach SceneDB's change hooks (and with
//! them the component's GPU row) and the class's `property_written`
//! normalization runs, as it does for the panel. A reference names a
//! component instance, or an object whose first instance of the class it
//! means.

use std::any::Any;
use std::sync::Arc;

use pulsar_reflection::{MethodFlags, PropertyMetadata, REGISTRY};
use pulsar_scenedb::Entity;
use pulsar_script_vm::types::TypeBinding;
use pulsar_script_vm::{
    ComponentAddressing, ComponentProvider, NativeFn, NativeProvider, Param, ProvidedComponent,
    ScriptError, Signature, Type, TypeRegistry, Value,
};

use crate::WorldComponentRegistration;

// Scene-vocabulary components are not reflected `EngineClass`es, so the
// world registry does not list them; their script surface is the
// `#[component_methods]` block next to the component.
pulsar_script_vm::script_component!(pulsar_scene_model::Transform, "Transform");

inventory::submit! {
    ComponentProvider { components: world_components }
}

inventory::submit! {
    NativeProvider { natives: world_component_natives }
}

fn world_components() -> Vec<ProvidedComponent> {
    crate::runtime::world_components()
        .iter()
        .copied()
        .map(|r| ProvidedComponent {
            name: r.class_name,
            id: r.component_type,
            // A reference names a component instance, or an object whose
            // first instance of the class it means.
            addressing: ComponentAddressing {
                resolve: pulsar_scene_model::attachments::holder_of,
                object: pulsar_scene_model::attachments::object_of,
            },
        })
        .collect()
}

fn world_component_natives() -> Vec<NativeFn> {
    let mut natives = Vec::new();
    for registration in crate::runtime::world_components().iter().copied() {
        let class = registration.class_name;
        let ty = Type::Component(class.to_owned());
        if let Some(instance) = REGISTRY.create_instance(class) {
            for property in instance.get_properties() {
                natives.extend(property_natives(registration, &ty, property));
            }
        }
        for method in REGISTRY.get_methods(class).unwrap_or_default() {
            natives.extend(method_native(registration, &ty, method));
        }
    }
    natives
}

/// The names of the natives the world classes register, for the lifecycle
/// leak audit (`crate::audit`).
pub(crate) fn native_names() -> Vec<String> {
    world_component_natives()
        .into_iter()
        .map(|native| native.name)
        .collect()
}

/// The component-instance entity a script component reference names: the
/// instance itself, or its owner object's first instance of `class`.
fn instance_of(
    world: &pulsar_scenedb::World,
    value: &Value,
    class: &str,
) -> Result<Entity, ScriptError> {
    let entity = value
        .as_component()
        .map(|c| c.entity)
        .ok_or_else(|| ScriptError::native("expected a component reference"))?;
    crate::instances::resolve_instance(world, entity, class, 0)
        .ok_or_else(|| missing(entity, class))
}

fn missing(entity: Entity, class: &str) -> ScriptError {
    ScriptError::native(format!("{entity:?} has no {class}"))
}

fn property_natives(
    registration: &'static WorldComponentRegistration,
    ty: &Type,
    property: PropertyMetadata,
) -> Vec<NativeFn> {
    let class = registration.class_name;
    let Some(binding) = TypeRegistry::global().binding(property.type_info.type_id) else {
        tracing::debug!(
            "script natives: skipping {class}.{}: type not script-visible",
            property.name
        );
        return Vec::new();
    };
    let value_ty = binding.script_type();
    let name = property.name;
    let category = property.category;
    let property = Arc::new(property);

    let getter = Arc::clone(&property);
    let mut get = NativeFn::builder(format!("{class}::get_{name}"))
        .doc(format!("The {class}'s {}.", getter.display_name))
        .flags(MethodFlags {
            side_effect_free: true,
            deterministic: false,
        })
        .method_of(ty.clone())
        .params(["self"])
        .attr("property", name);
    let mut set = NativeFn::builder(format!("{class}::set_{name}"))
        .doc(set_doc(class, &property))
        .method_of(ty.clone())
        .params(["self", "value"])
        .attr("property", name);
    if let Some(category) = category {
        get = get.attr("category", category);
        set = set.attr("category", category);
    }

    let get = get.build_raw(
        Signature::new([Param::new(ty.clone())], value_ty.clone()),
        Box::new(move |host, args| {
            let entity = instance_of(host.world(), &args[0], class)?;
            let instance = (registration.get_as_engine_class)(host.world(), entity)
                .ok_or_else(|| missing(entity, class))?;
            let value = (getter.getter)(instance);
            Ok(binding.to_value(&*value))
        }),
    );
    let set = set.build_raw(
        Signature::new([Param::new(ty.clone()), Param::new(value_ty)], Type::Unit),
        Box::new(move |host, args| {
            let entity = instance_of(host.world(), &args[0], class)?;
            let mut value = binding.from_value(&args[1]).map_err(ScriptError::native)?;
            crate::property_limits::keep(class, &property, &mut *value);
            let world = host.world_mut()?;
            {
                let mut instance = (registration.get_as_engine_class_mut)(world, entity)
                    .ok_or_else(|| missing(entity, class))?;
                (property.setter)(&mut *instance, value);
                (registration.property_written)(&mut *instance, Some(name));
                // The guard reports the write to SceneDB as it drops, here;
                // GPU rows follow through SceneDB's own mirror dispatch.
            }
            Ok(Value::Unit)
        }),
    );
    vec![get, set]
}

fn set_doc(class: &str, property: &PropertyMetadata) -> String {
    let name = &property.display_name;
    if property.limits.is_limiting() {
        format!("Set the {class}'s {name}, a number {}.", property.limits)
    } else {
        format!("Set the {class}'s {name}.")
    }
}

/// The bindings of a reflected method that scripts can call: one for each
/// parameter, and one for what it returns.
pub struct MethodTypes {
    pub params: Vec<&'static TypeBinding>,
    pub returns: Option<&'static TypeBinding>,
}

/// How scripts pass values to `method` of `class` and take its answer. `None`
/// when they cannot represent one of its types: such a method has no native.
pub fn script_method_types(
    class: &str,
    method: &pulsar_reflection::MethodMetadata,
) -> Option<MethodTypes> {
    let types = TypeRegistry::global();
    let mut params = Vec::with_capacity(method.params.len());
    for param in &method.params {
        let Some(binding) = types.binding(param.type_info.type_id) else {
            tracing::debug!(
                "script natives: skipping {class}::{}: parameter type not script-visible",
                method.name
            );
            return None;
        };
        params.push(binding);
    }
    let returns = match &method.return_type {
        None => None,
        Some(ret) => {
            let Some(binding) = types.binding(ret.type_info.type_id) else {
                tracing::debug!(
                    "script natives: skipping {class}::{}: return type not script-visible",
                    method.name
                );
                return None;
            };
            Some(binding)
        }
    };
    Some(MethodTypes { params, returns })
}

fn method_native(
    registration: &'static WorldComponentRegistration,
    ty: &Type,
    method: pulsar_reflection::MethodMetadata,
) -> Option<NativeFn> {
    let class = registration.class_name;
    let MethodTypes {
        params: bindings,
        returns: ret_binding,
    } = script_method_types(class, &method)?;
    let mut params = vec![Param::new(ty.clone())];
    params.extend(bindings.iter().map(|b| Param::new(b.script_type())));
    let ret_ty = ret_binding.map_or(Type::Unit, |b| b.script_type());

    let mut names = vec!["self"];
    names.extend(method.params.iter().map(|p| p.name));
    let mut builder = NativeFn::builder(format!("{class}::{}", method.name))
        .doc(method.display_name.clone())
        .method_of(ty.clone())
        .params(names)
        .attr("access", "write");
    if method.flags.side_effect_free {
        builder = builder.side_effect_free();
    }
    if let Some(category) = method.category {
        builder = builder.attr("category", category);
    }
    let name = method.name;
    let caller = method.caller;
    Some(builder.build_raw(
        Signature::new(params, ret_ty),
        Box::new(move |host, args| {
            let entity = instance_of(host.world(), &args[0], class)?;
            // Built from each parameter's own binding, so every argument has
            // exactly the type the generated caller downcasts to.
            let boxed: Vec<Box<dyn Any>> = bindings
                .iter()
                .zip(&args[1..])
                .map(|(b, v)| b.from_value(v).map_err(ScriptError::native))
                .collect::<Result<_, _>>()?;
            let world = host.world_mut()?;
            let result = {
                let mut instance = (registration.get_as_engine_class_mut)(world, entity)
                    .ok_or_else(|| missing(entity, class))?;
                let result = caller(&mut *instance, boxed);
                // The method may have written any field.
                (registration.property_written)(&mut *instance, None);
                result
            };
            match (ret_binding, result) {
                (Some(binding), Some(value)) => Ok(binding.to_value(&*value)),
                (Some(_), None) => Err(ScriptError::native(format!(
                    "{class}::{name} returned nothing"
                ))),
                (None, _) => Ok(Value::Unit),
            }
        }),
    ))
}
