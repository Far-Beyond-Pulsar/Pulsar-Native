//! A component class of another plugin, used at the cost of one's own.
//!
//! A plugin does not link the crate of a component another plugin owns: that
//! plugin may be absent. It links the owner's api crate, where the owner says
//! which properties of the component others may use, with their types:
//!
//! ```ignore
//! pulsar_world_registry::component_api! {
//!     /// What moves a character through the world.
//!     pub struct CharacterController for "CharacterControllerComponent" {
//!         /// Metres per second, asked of it.
//!         pub desired_velocity: [f32; 3],
//!         /// Whether it stands on something.
//!         pub grounded: bool,
//!     }
//! }
//! ```
//!
//! It is resolved once, for a frame or a session, and what comes of it reads
//! and writes the live values: no name is looked up again, nothing is boxed
//! and nothing goes through JSON.
//!
//! ```ignore
//! let Some(controllers) = CharacterController::resolve() else {
//!     return; // the plugin is absent
//! };
//! for object in objects {
//!     let Some(controller) = controllers.on(world, object) else { continue };
//!     if controllers.grounded.get(world, controller) == Some(&true) { /* .. */ }
//! }
//! ```
//!
//! The owner has a test that it resolves with the class registered: a property
//! renamed or of another type fails there, not in who uses it.
//!
//! [`crate::get_component_property`] and its like take names and JSON on every
//! call. They are for what happens once: placing an object, loading, an editor.

use std::any::{Any, TypeId};
use std::marker::PhantomData;

use pulsar_scene_model::attachments;
use pulsar_scenedb::{ComponentId, Entity, World};

use crate::WorldComponentRegistration;

/// Declares what other plugins may use of a component, in its plugin's api
/// crate ([module docs](crate::class_access)).
#[macro_export]
macro_rules! component_api {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident for $class:literal {
            $($(#[$field_meta:meta])* $field_vis:vis $field:ident: $ty:ty,)*
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug)]
        $vis struct $name {
            class: $crate::Class,
            $($(#[$field_meta])* $field_vis $field: $crate::Property<$ty>,)*
        }

        impl $name {
            /// The component's class.
            pub const CLASS: &'static str = $class;

            /// `None` while the plugin of the component is absent.
            pub fn resolve() -> ::core::option::Option<Self> {
                let class = $crate::Class::named(Self::CLASS)?;
                ::core::option::Option::Some(Self {
                    $($field: class.property(::core::stringify!($field))?,)*
                    class,
                })
            }

            /// The first component of the class on `object`, enabled or not, or
            /// `object` itself when it is one: what the properties are asked of.
            pub fn on(
                &self,
                world: &$crate::pulsar_scenedb::World,
                object: $crate::pulsar_scenedb::Entity,
            ) -> ::core::option::Option<$crate::pulsar_scenedb::Entity> {
                self.class.on(world, object)
            }
        }
    };
}

/// The `#[property]` fields of a class, then those of its `#[sub_props]`
/// groups, by number. `#[derive(EngineClass)]` implements it.
pub trait PropertyFields: 'static {
    /// How many there are.
    const COUNT: usize;

    /// The number and type of the property with a name.
    fn property(name: &str) -> Option<(usize, TypeId)>;
    fn field(&self, index: usize) -> Option<&dyn Any>;
    fn field_mut(&mut self, index: usize) -> Option<&mut dyn Any>;
}

/// [`PropertyFields`] of a class whose type is not known, as its registration
/// carries it.
#[derive(Clone, Copy)]
pub struct PropertyAccess {
    property: fn(&str) -> Option<(usize, TypeId)>,
    get: fn(&dyn Any, usize) -> Option<&dyn Any>,
    get_mut: fn(&mut dyn Any, usize) -> Option<&mut dyn Any>,
}

impl PropertyAccess {
    /// Of a class whose `EngineClass` is written by hand: its properties are
    /// reached by name only.
    pub const NONE: Self = Self {
        property: |_| None,
        get: |_, _| None,
        get_mut: |_, _| None,
    };

    pub const fn of<T: PropertyFields>() -> Self {
        Self {
            property: T::property,
            get: |value, index| value.downcast_ref::<T>()?.field(index),
            get_mut: |value, index| value.downcast_mut::<T>()?.field_mut(index),
        }
    }
}

/// A component class that is registered.
#[derive(Clone, Copy)]
pub struct Class(&'static WorldComponentRegistration);

impl std::fmt::Debug for Class {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.class_name)
    }
}

impl Class {
    /// `None` while the plugin of the class is absent.
    pub fn named(name: &str) -> Option<Self> {
        crate::find(name).map(Self)
    }

    /// The entity with the value: `object`'s first component of the class,
    /// enabled or not, or `object` itself when it is one.
    pub fn on(self, world: &World, object: Entity) -> Option<Entity> {
        attachments::holder_of(world, object, (self.0.component_type)())
    }

    /// Its property `name`. `None`, and an error in the log, when it has none of
    /// that name and type.
    pub fn property<T: 'static>(self, name: &'static str) -> Option<Property<T>> {
        let found = (self.0.properties.property)(name);
        let Some((index, _)) = found.filter(|(_, of)| *of == TypeId::of::<T>()) else {
            let (class, of) = (self.0.class_name, std::any::type_name::<T>());
            tracing::error!("{class} has no property {name} of type {of}");
            return None;
        };
        Some(Property {
            class: self.0,
            component: (self.0.component_type)(),
            index,
            name,
            of: PhantomData,
        })
    }
}

/// A property of a registered class ([`Class::property`]).
pub struct Property<T> {
    class: &'static WorldComponentRegistration,
    component: ComponentId,
    index: usize,
    name: &'static str,
    of: PhantomData<fn() -> T>,
}

impl<T> Clone for Property<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Property<T> {}

impl<T> std::fmt::Debug for Property<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.class.class_name, self.name)
    }
}

impl<T: 'static> Property<T> {
    /// Of the instance at `instance` ([`Class::on`]).
    pub fn get(self, world: &World, instance: Entity) -> Option<&T> {
        let value = world.get_dyn(instance, self.component)?;
        (self.class.properties.get)(value, self.index)?.downcast_ref()
    }

    /// Writes `value` unless the property has it already, so what watches the
    /// component hears of changes only. `false` when there is no such instance.
    pub fn set(self, world: &mut World, instance: Entity, value: T) -> bool
    where
        T: PartialEq,
    {
        match self.get(world, instance) {
            None => return false,
            Some(current) if *current == value => return true,
            Some(_) => {}
        }
        let Some(mut guard) = world.get_dyn_mut(instance, self.component) else {
            return false;
        };
        let written = (self.class.properties.get_mut)(&mut *guard, self.index)
            .and_then(|property| property.downcast_mut::<T>())
            .map(|property| *property = value)
            .is_some();
        // As after any reflected write, inside the same guard.
        if let Some(class) = (self.class.value_as_engine_class_mut)(&mut *guard) {
            (self.class.property_written)(class, Some(self.name));
        }
        written
    }
}
