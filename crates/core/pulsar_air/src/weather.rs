//! The weather at a place: what wets, whitens, dries and buries the ground.
//!
//! Whoever computes the weather of a level tells of it through a
//! [`WeatherRegistration`] of its plugin's root. A level without one has none,
//! and each thing keeps to its own settings.

use glam::{DVec3, Vec3};
use pulsar_scenedb::World;

/// The weather at one place, near its ground.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weather {
    /// Of the air, K.
    pub warmth: f32,
    /// The mean wind, m/s, in the world's axes. For the gusts in it ask
    /// [`crate::wind_at`].
    pub wind: Vec3,
    /// Metres of liquid that rain on it a second.
    pub rain: f32,
    /// The same of what falls as snow, melted.
    pub snow: f32,
    /// Dust over it, kg/m²: what is in the air, not what lies.
    pub dust: f32,
    /// Dust that settles on it, kg/m² a second.
    pub settles: f32,
    /// How much of the sky the clouds hide, 0 to 1.
    pub cover: f32,
    /// How wet the weather has left the top of the soil in the country around, 0
    /// to 1. It is the mean of a wide land, so it says how a place is that
    /// nobody has looked after yet. What falls on one place since then is `rain`.
    /// 0 where there is only sea.
    pub soaked: f32,
    /// Snow that lies in that country, kg/m² (mm of water).
    pub lies: f32,
}

/// The weather at `place`. None where there is none.
pub fn at(world: &World, place: DVec3) -> Option<Weather> {
    let mut one = Vec::with_capacity(1);
    at_all(world, &[place], &mut one);
    one.pop().flatten()
}

/// The weather at each of `places`, in `into`, which is emptied first. None at
/// one that has none. For many places: it looks for the weather once.
pub fn at_all(world: &World, places: &[DVec3], into: &mut Vec<Option<Weather>>) {
    into.clear();
    if let Some(weather) = pulsar_plugins::registered::<WeatherRegistration>().next() {
        (weather.at)(world, places, into);
    }
    into.resize(places.len(), None);
}

/// A plugin's weather. One of them in a project has some.
pub struct WeatherRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the weather at each of the places, in their order. It may add
    /// nothing where there is none at all.
    pub at: fn(&World, &[DVec3], &mut Vec<Option<Weather>>),
}

impl pulsar_plugins::Contribution for WeatherRegistration {
    const CATEGORY: &'static str = "scene.weather";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(WeatherRegistration);
