//! A plugin's live status of its component: a line the properties panel shows
//! on the component's card and keeps current while it is shown (work being
//! done for the component in the background).

use std::any::Any;
use std::sync::Arc;

/// Reads the line to show now, or nothing. Asked a few times a second while the
/// card is shown, without the world: keep it cheap.
pub type ComponentStatus = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Submitted by the plugin that owns the class.
pub struct ComponentStatusRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub class_name: &'static str,
    /// From a value of the class, what to watch for it; `None` when it has no
    /// status. Called again when the value changes.
    pub watch: fn(&dyn Any) -> Option<ComponentStatus>,
}

impl pulsar_plugins::Contribution for ComponentStatusRegistration {
    const CATEGORY: &'static str = "component.status";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class_name.to_string()
    }
}

pulsar_plugins::registration!(ComponentStatusRegistration);

/// `class_name`'s status watcher, if a plugin registered one.
pub fn component_status_watch(class_name: &str) -> Option<fn(&dyn Any) -> Option<ComponentStatus>> {
    pulsar_plugins::registered::<ComponentStatusRegistration>()
        .find(|registration| registration.class_name == class_name)
        .map(|registration| registration.watch)
}
