//! The hour of a level, where a plugin keeps a clock for it.
//!
//! A level has at most one time of day that play goes by: what people do at
//! what hour asks it. Whoever keeps it tells of it through a
//! [`ClockRegistration`] of its plugin's root. What else follows the hour, such
//! as the sun, asks here and names no clock.

use pulsar_scenedb::World;

/// The hour of the level's clock, 0 to 24. None in a level without one.
pub fn hour(world: &World) -> Option<f32> {
    pulsar_plugins::registered::<ClockRegistration>()
        .next()
        .and_then(|registration| (registration.hour)(world))
}

/// Set the level's clock to `hour`. Nothing happens in a level without one.
pub fn set_hour(world: &mut World, hour: f32) {
    if let Some(registration) = pulsar_plugins::registered::<ClockRegistration>().next() {
        (registration.set_hour)(world, hour);
    }
}

/// A plugin's clock. One of them in a project has one.
pub struct ClockRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// The hour, if this plugin has a clock in the scene. Asked every frame.
    pub hour: fn(&World) -> Option<f32>,
    pub set_hour: fn(&mut World, f32),
}

impl pulsar_plugins::Contribution for ClockRegistration {
    const CATEGORY: &'static str = "scene.clock";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ClockRegistration);
