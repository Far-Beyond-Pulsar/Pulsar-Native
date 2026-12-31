//! Which of a component's fields name other objects, so that a copy of a group
//! of objects can name the copies.
//!
//! The text is what `pulsar_scene_model::object_ref` reads: an object's id, or
//! else its name.

use std::any::Any;

use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

use crate::instances::{clone_instance_value, set_instance_value, InstanceValue};

/// Submitted by the plugin that owns the class.
pub struct ObjectReferenceRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub class_name: &'static str,
    /// Shows every field of a value of the class that names an object.
    pub visit: fn(&mut dyn Any, &mut dyn FnMut(&mut String)),
}

impl pulsar_plugins::Contribution for ObjectReferenceRegistration {
    const CATEGORY: &'static str = "component.object_references";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(ObjectReferenceRegistration);

/// Give the fields of the component `instance` that name an object the text
/// `renamed` has for theirs; it leaves those alone that it has none for.
/// Whether anything changed.
pub fn rename_object_references(
    world: &mut World,
    instance: Entity,
    renamed: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let Some(class) = attachments::meta(world, instance).map(|meta| meta.class_name.clone()) else {
        return false;
    };
    let Some(registration) = pulsar_plugins::registered::<ObjectReferenceRegistration>()
        .find(|registration| registration.class_name == class)
    else {
        return false;
    };
    let Some(mut value) = clone_instance_value(world, instance) else {
        return false;
    };
    let mut changed = false;
    (registration.visit)(value.as_mut(), &mut |text| {
        if let Some(new) = renamed(text.trim()).filter(|new| new != text) {
            *text = new;
            changed = true;
        }
    });
    if !changed {
        return false;
    }
    match set_instance_value(world, instance, InstanceValue::Value(value)) {
        Ok(()) => true,
        Err(error) => {
            tracing::error!("Could not point a copied `{class}` at the copies: {error}");
            false
        }
    }
}

/// The texts of the fields of the component `instance` that name an object.
pub fn object_references(world: &World, instance: Entity) -> Vec<String> {
    let mut texts = Vec::new();
    let Some(class) = attachments::meta(world, instance).map(|meta| meta.class_name.clone()) else {
        return texts;
    };
    let Some(registration) = pulsar_plugins::registered::<ObjectReferenceRegistration>()
        .find(|registration| registration.class_name == class)
    else {
        return texts;
    };
    if let Some(mut value) = clone_instance_value(world, instance) {
        (registration.visit)(value.as_mut(), &mut |text| texts.push(text.clone()));
    }
    texts
}
