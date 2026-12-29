//! Where the sun of a level stands: what tells the hour.
//!
//! A level's sun is one of its lights. Whoever owns those tells of it through a
//! [`SunRegistration`] of its plugin's root. What a day does to a thing, such as
//! ground that gets warm and flowers that close, asks here and names no light.

use glam::Vec3;
use pulsar_scenedb::World;

/// The direction to the sun of the level in `world`, in its axes: one for all
/// of it, by day and by night. None in a level without a sun.
pub fn toward(world: &World) -> Option<Vec3> {
    pulsar_plugins::registered::<SunRegistration>()
        .next()
        .and_then(|registration| (registration.toward)(world))
        .and_then(Vec3::try_normalize)
}

/// A plugin's sun. One of them in a project has one.
pub struct SunRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// The way to the sun, if this plugin has one in the scene. Asked every
    /// frame.
    pub toward: fn(&World) -> Option<Vec3>,
}

impl pulsar_plugins::Contribution for SunRegistration {
    const CATEGORY: &'static str = "scene.sun";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SunRegistration);
