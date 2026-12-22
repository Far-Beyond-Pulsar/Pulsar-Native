//! A plugin's check of its component's authored value: a likely mistake the
//! properties panel shows on the component's card.

use std::any::Any;

/// Submitted by the plugin that owns the class.
pub struct ComponentWarningRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub class_name: &'static str,
    /// What is wrong with a value of the class, if anything.
    pub warning: fn(&dyn Any) -> Option<String>,
}

impl pulsar_plugins::Contribution for ComponentWarningRegistration {
    const CATEGORY: &'static str = "component.warning";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(ComponentWarningRegistration);

/// `class_name`'s check, if a plugin registered one.
pub fn component_warning_check(class_name: &str) -> Option<fn(&dyn Any) -> Option<String>> {
    pulsar_plugins::registered::<ComponentWarningRegistration>()
        .find(|registration| registration.class_name == class_name)
        .map(|registration| registration.warning)
}
