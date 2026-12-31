//! Script types and their bindings to Rust types.
//!
//! [`Type`] is what modules, signatures and registers are written in. It is
//! serializable and names every non-builtin type by a **stable script
//! name** (never a `TypeId` or `ComponentId`, which are process-local).
//!
//! The [`TypeRegistry`] binds those names to Rust types, for converting
//! between [`Value`]s and the `Box<dyn Any>` arguments of reflected methods:
//!
//! - builtins (`bool`, integers, floats, `String`, [`Entity`]) are always
//!   bound;
//! - components are bound with [`script_component!`](crate::script_component);
//! - plain value types (vectors, colors, ..) with
//!   [`script_value_type!`](crate::script_value_type).
//!
//! Bindings come only from the engine binary (link-time `inventory`), never
//! from hot-reloadable native libraries: a live [`Value::Object`] carries a
//! clone function, which must not point into code that can be unloaded.

mod binding;
mod registration;
mod registry;
mod script_value;

pub use binding::{ComponentBinding, TypeBinding};
pub use pulsar_script_module::types::{Type, MAX_TYPE_DEPTH};
pub use registration::{
    ComponentAddressing, ComponentProvider, ComponentRegistration, EventValueCodecRegistration,
    PlainValueRegistration, ProvidedComponent, TextTypeRegistration, ValueOpsRegistration,
    ValueTypeRegistration,
};
pub use registry::TypeRegistry;
pub use script_value::{Obj, Outcome, ScriptKey, ScriptValue};
