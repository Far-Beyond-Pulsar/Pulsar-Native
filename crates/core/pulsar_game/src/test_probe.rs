//! A registered world component for tests (`VmProbe`, one `charges: i32`
//! property and an `add_charges` method), registered the same way
//! `#[engine_class]` components are.

use pulsar_reflection::{
    ComponentMethodRegistration, EngineClass, EngineClassRegistration, MethodFlags, MethodMetadata,
    MethodParameter, MethodReturnType, PropertyMetadata, RuntimeTypeInfo, RUNTIME_TYPE_REGISTRY,
};
use pulsar_scenedb::{component_id, Entity, World};
use pulsar_world_registry::WorldComponentRegistration;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

// ── Probe component ──────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct VmProbe {
    pub(crate) charges: i32,
}

#[pulsar_scenedb::component_methods]
impl VmProbe {
    #[reflect_method]
    fn spend(&mut self, amount: i32) -> i32 {
        self.charges -= amount;
        self.charges
    }

    /// Named as the property's own setter: scripts call this one.
    #[reflect_method]
    fn set_charges(&mut self, value: i32) {
        self.charges = value * 10;
    }

    /// Give `amount` charges to the probe of `other`.
    #[world_method]
    fn give(world: &mut World, entity: Entity, other: Entity, amount: i32) -> Result<(), String> {
        let other = pulsar_world_registry::instances::resolve_instance(world, other, "VmProbe", 0)
            .ok_or("the other object has no VmProbe")?;
        world.get_mut::<VmProbe>(entity).ok_or("no probe")?.charges -= amount;
        world.get_mut::<VmProbe>(other).ok_or("no probe")?.charges += amount;
        Ok(())
    }
}

impl pulsar_reflection::PropertyDefaults for VmProbe {
    fn property_default(&self, _property: &str) -> Option<Box<dyn std::any::Any>> {
        None
    }
}

impl EngineClass for VmProbe {
    fn class_name() -> &'static str {
        "VmProbe"
    }

    fn get_properties(&self) -> Vec<PropertyMetadata> {
        let type_info: &'static RuntimeTypeInfo =
            RUNTIME_TYPE_REGISTRY.get::<i32>().expect("i32 registered");
        vec![PropertyMetadata {
            name: "charges",
            display_name: "Charges".into(),
            category: None,
            category_color: None,
            category_default_collapsed: false,
            category_order: None,
            replicated: true,
            limits: pulsar_reflection::PropertyLimits::NONE,
            type_info,
            getter: Box::new(|c: &dyn EngineClass| {
                Box::new(c.as_any().downcast_ref::<VmProbe>().unwrap().charges)
            }),
            setter: Box::new(|c: &mut dyn EngineClass, v: Box<dyn std::any::Any>| {
                if let Some(v) = v.downcast_ref::<i32>() {
                    c.as_any_mut().downcast_mut::<VmProbe>().unwrap().charges = *v;
                }
            }),
        }]
    }

    fn get_methods() -> Vec<MethodMetadata> {
        let i32_info: &'static RuntimeTypeInfo =
            RUNTIME_TYPE_REGISTRY.get::<i32>().expect("i32 registered");
        let set_charges = MethodMetadata {
            name: "set_charges",
            display_name: "Set Charges".into(),
            category: None,
            params: vec![MethodParameter {
                name: "value",
                type_info: i32_info,
            }],
            return_type: None,
            flags: MethodFlags::NONE,
            caller: Box::new(|_, _| unreachable!("the block has one of this name")),
        };
        let add_charges = MethodMetadata {
            name: "add_charges",
            display_name: "Add Charges".into(),
            category: None,
            params: vec![MethodParameter {
                name: "amount",
                type_info: i32_info,
            }],
            return_type: Some(MethodReturnType {
                type_info: i32_info,
            }),
            flags: MethodFlags::NONE,
            caller: Box::new(
                |c: &mut dyn EngineClass, args: Vec<Box<dyn std::any::Any>>| {
                    let amount = args
                        .first()
                        .and_then(|a| a.downcast_ref::<i32>())
                        .copied()?;
                    let probe = c.as_any_mut().downcast_mut::<VmProbe>()?;
                    // Panics in a release build too, which a plain `+=` does not.
                    probe.charges = probe.charges.checked_add(amount).expect("charges overflow");
                    Some(Box::new(probe.charges))
                },
            ),
        };
        vec![set_charges, add_charges]
    }

    fn create_default() -> Box<dyn EngineClass> {
        Box::new(Self::default())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn clone_boxed(&self) -> Box<dyn EngineClass> {
        Box::new(self.clone())
    }

    fn to_json(&self) -> Result<JsonValue, String> {
        serde_json::to_value(self).map_err(|e| e.to_string())
    }
}

fn vm_probe_get(world: &World, entity: Entity) -> Option<&dyn EngineClass> {
    world.get::<VmProbe>(entity).map(|c| c as &dyn EngineClass)
}

fn vm_probe_get_mut(
    world: &mut World,
    entity: Entity,
) -> Option<pulsar_world_registry::EngineClassMut<'_>> {
    pulsar_world_registry::EngineClassMut::of::<VmProbe>(world, entity)
}

fn vm_probe_remove(world: &mut World, entity: Entity) {
    let _ = world.remove::<VmProbe>(entity);
}

pulsar_world_registry::inventory::submit! {
    WorldComponentRegistration {
        origin: env!("CARGO_PKG_NAME"),
        class_name: "VmProbe",
        component_type: component_id::<VmProbe>,
        default_value: pulsar_world_registry::values::erased::default_value::<VmProbe>,
        decode: pulsar_world_registry::values::erased::decode_json::<VmProbe>,
        clone_value: pulsar_world_registry::values::erased::clone_value::<VmProbe>,
        value_as_engine_class: pulsar_world_registry::values::erased::as_engine_class::<VmProbe>,
        value_as_engine_class_mut: pulsar_world_registry::values::erased::as_engine_class_mut::<VmProbe>,
        register_erased: pulsar_scenedb::register_component::<VmProbe>,
        remove: vm_probe_remove,
        get_as_engine_class: vm_probe_get,
        get_as_engine_class_mut: vm_probe_get_mut,
        property_written: pulsar_world_registry::values::erased::no_property_written,
        properties: pulsar_world_registry::PropertyAccess::NONE,
        carry_over: None,
        requires: &[],
        presentation: pulsar_world_registry::Presentation::Component,
        schema: &pulsar_world_registry::Schema::NONE,
    }
}

pulsar_reflection::inventory::submit! {
    EngineClassRegistration {
        name: "VmProbe",
        category: None,
        constructor: <VmProbe as EngineClass>::create_default,
        from_json: None,
    }
}

pulsar_reflection::inventory::submit! {
    ComponentMethodRegistration {
        class_name: "VmProbe",
        methods: <VmProbe as EngineClass>::get_methods,
    }
}
