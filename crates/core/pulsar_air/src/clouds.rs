//! The clouds over a place, for whatever in a game takes water from them or
//! gives them some.
//!
//! Whoever owns the clouds tells of them through a [`CloudsRegistration`] of
//! its plugin's root. A level has them while it is played.

use glam::DVec3;
use pulsar_scenedb::World;

/// The clouds over a round piece of ground, counted less towards its edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clouds {
    /// How much of the sky there they hide: 0 a clear sky, 1 all of it.
    pub cover: f32,
    /// The water in them, m³.
    pub held: f64,
    /// How much more there is room for, m³.
    pub room: f64,
}

/// The clouds over `place`, `radius` metres around. None where there is no
/// sky that could have any.
pub fn over(world: &World, place: DVec3, radius: f64) -> Option<Clouds> {
    (registered()?.over)(world, place, radius)
}

/// Takes up to `amount` m³ out of the clouds over `place`, `radius` metres
/// around: they thin. Returns what they gave.
pub fn take(world: &mut World, place: DVec3, radius: f64, amount: f64) -> f64 {
    change(world, place, radius, -amount.max(0.0)).abs()
}

/// Gives up to `amount` m³ to the sky over `place`, `radius` metres around:
/// clouds grow. Returns what they took.
pub fn give(world: &mut World, place: DVec3, radius: f64, amount: f64) -> f64 {
    change(world, place, radius, amount.max(0.0)).abs()
}

/// What rains on `place` now: metres of water a second.
pub fn rain(world: &World, place: DVec3) -> f64 {
    let rain = registered().map_or(0.0, |clouds| (clouds.rain)(world, place));
    if rain.is_finite() { rain.max(0.0) } else { 0.0 }
}

fn change(world: &mut World, place: DVec3, radius: f64, amount: f64) -> f64 {
    if amount == 0.0 || !(amount + radius).is_finite() || !place.is_finite() {
        return 0.0;
    }
    registered().map_or(0.0, |clouds| (clouds.change)(world, place, radius, amount))
}

fn registered() -> Option<&'static CloudsRegistration> {
    pulsar_plugins::registered::<CloudsRegistration>().next()
}

/// A plugin's clouds. One of them in a project has some.
pub struct CloudsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// The clouds over a place, so many metres around.
    pub over: fn(&World, DVec3, f64) -> Option<Clouds>,
    /// Gives them so many m³, or takes them where it is negative, over a place
    /// and so many metres around. Returns what moved, of the same sign.
    pub change: fn(&mut World, DVec3, f64, f64) -> f64,
    /// What rains on a place: metres of water a second.
    pub rain: fn(&World, DVec3) -> f64,
}

impl pulsar_plugins::Contribution for CloudsRegistration {
    const CATEGORY: &'static str = "scene.clouds";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(CloudsRegistration);
