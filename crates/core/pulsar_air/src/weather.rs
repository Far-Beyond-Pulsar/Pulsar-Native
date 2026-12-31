//! The weather at a place: what wets, whitens, dries and buries the ground.
//!
//! Whoever computes the weather of a level tells of it through a
//! [`WeatherRegistration`] of its plugin's root. A level without one has none,
//! and each thing keeps to its own settings.

use glam::{DVec3, Vec3};
use pulsar_scenedb::World;

/// The weather at one place, near its ground, at this hour of its day
/// ([`crate::sun`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weather {
    /// Of the air, K.
    pub warmth: f32,
    /// The same as the mean of its day: what snow lies by, and frozen ground.
    pub day_warmth: f32,
    /// How near the air at the ground is to dew, 0 to 1: its relative humidity.
    /// 0 where it has no vapour at all.
    pub damp: f32,
    /// Drops of mist in the air along the low land around, kg/m³: what the night
    /// made too cold for its damp air. 0.0001 leaves 200 m to see.
    pub mist: f32,
    /// The mean wind, m/s, in the world's axes. For the gusts in it ask
    /// [`crate::wind_at`].
    pub wind: Vec3,
    /// Metres of liquid that rain on it a second.
    pub rain: f32,
    /// The same of what falls as snow, melted.
    pub snow: f32,
    /// Dust over it, kg/m²: what is in the air, not what lies.
    pub dust: f32,
    /// How much of the light from straight above that dust takes: its optical
    /// depth. 1 leaves a third of it.
    pub dims: f32,
    /// How far up from the ground most of that dust reaches, m.
    pub dust_reaches: f32,
    /// Dust that the wind lifts from it, kg/m² a second.
    pub lifts: f32,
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
    /// Seconds of the weather that go by in one of the game: 1 in real time, 0
    /// while it stands still. What falls, lifts and settles is for each second of
    /// the weather, so whoever adds it up over a frame takes the frame's seconds
    /// times this.
    pub runs: f32,
    /// What the drops of the rain here are like.
    pub drops: Drops,
}

/// What the drops of a rain are like, beside those of water.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drops {
    /// The colour of them, linear.
    pub colour: Vec3,
    /// How many times as large they are.
    pub size: f32,
    /// How many times as fast they fall, beside what the gravity does.
    pub speed: f32,
}

impl Default for Drops {
    /// Water's.
    fn default() -> Self {
        Self {
            colour: Vec3::ONE,
            size: 1.0,
            speed: 1.0,
        }
    }
}

/// Rain of 1 mm an hour takes so much of the light in a metre, and more rain
/// more, to this power: one sees 11.6 km (Atlas 1953).
const RAIN: (f32, f32) = (0.25e-3, 0.63);
/// Snow, as 1 mm of water an hour: 11 dB in a km (Warner and Gunn 1969).
const SNOW: f32 = 2.5e-3;

/// Millimetres an hour of so many metres a second.
pub fn an_hour(metres: f32) -> f32 {
    metres.max(0.0) * 1000.0 * 3600.0
}

impl Weather {
    /// How much of the light the rain in the air takes in a metre.
    pub fn rain_takes(&self) -> f32 {
        RAIN.0 * an_hour(self.rain).powf(RAIN.1)
    }

    /// The same of the snow.
    pub fn snow_takes(&self) -> f32 {
        SNOW * an_hour(self.snow)
    }
}

/// The weather at `place`. None where there is none.
pub fn at(world: &World, place: DVec3) -> Option<Weather> {
    let mut one = Vec::with_capacity(1);
    at_all(world, &[place], &mut one);
    one.pop().flatten()
}

/// The weather at `place`; in a level without any, the rain of its clouds
/// ([`crate::clouds::rain`]) and its wind on a mild day.
pub fn or_clouds(world: &World, place: DVec3) -> Weather {
    at(world, place).unwrap_or_else(|| {
        let rain = crate::clouds::rain(world, place) as f32;
        Weather {
            warmth: MILD,
            day_warmth: MILD,
            // Rain makes the air damp.
            damp: if rain > 0.0 { 0.97 } else { 0.6 },
            wind: crate::wind_at(world, place),
            rain,
            runs: 1.0,
            ..Weather::default()
        }
    })
}

/// 15 °C.
const MILD: f32 = 288.15;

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
