//! What the properties panel marks as changed, over every installed plugin's
//! components.

use crate::scene_edit::classes::property_equals_default;
use installed_plugins as _;
use pulsar_reflection::REGISTRY;

/// A component just added is at its defaults: the panel marks nothing on it.
/// One that fails names a default (`#[property(default = ...)]`) that its
/// `impl Default` does not give, or makes a value for each instance (an id, a
/// seed), which is `#[property(no_default)]`.
#[test]
fn a_new_component_is_at_its_defaults() {
    let mut checked = 0;
    let mut changed = Vec::new();
    for class in REGISTRY.get_class_names() {
        let (Some(new), Some(defaults)) = (
            REGISTRY.create_instance(class),
            REGISTRY.create_instance(class),
        ) else {
            continue;
        };
        for property in new.get_properties() {
            let Some(default) = defaults.property_default(property.name) else {
                continue;
            };
            checked += 1;
            if !property_equals_default((property.getter)(new.as_ref()).as_ref(), default.as_ref())
            {
                changed.push(format!("{class}.{}", property.name));
            }
        }
    }
    assert!(checked > 500, "only {checked} properties were found");
    assert!(changed.is_empty(), "changed when new: {changed:#?}");
}

/// The setter of every property takes what its default gives, so the revert
/// button works on it.
#[test]
fn every_default_can_be_written_back() {
    for class in REGISTRY.get_class_names() {
        let (Some(mut value), Some(defaults)) = (
            REGISTRY.create_instance(class),
            REGISTRY.create_instance(class),
        ) else {
            continue;
        };
        for property in defaults.get_properties() {
            let Some(default) = defaults.property_default(property.name) else {
                continue;
            };
            let shown = (property.getter)(defaults.as_ref());
            assert_eq!(
                (*default).type_id(),
                (*shown).type_id(),
                "{class}.{}",
                property.name
            );
            (property.setter)(value.as_mut(), default);
        }
    }
}
