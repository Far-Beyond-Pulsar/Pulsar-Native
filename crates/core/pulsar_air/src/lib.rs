//! How the air of a level moves, the clouds in it ([`clouds`]), the weather at a
//! place ([`weather`]), its lightning ([`lightning`]) the sun that warms it
//! ([`sun`]) and the hour of its clock ([`clock`]).
//!
//! A level has one wind. Whoever owns it tells what it is through a
//! [`WindRegistration`] of its plugin's root. Whatever sways, drifts or is
//! blown along asks [`wind`], or [`air`] for the wind at a place with its
//! gusts, so it names no kind. What only the GPU moves reads the frame's wind
//! instead (`helio_frame_api::wind`): it is the same air.

pub mod clock;
pub mod clouds;
mod gusts;
pub mod lightning;
pub mod sun;
pub mod weather;

use glam::{DVec3, Vec3};
use pulsar_scenedb::{ChangeCursor, World};

/// The wind of a level, near its ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wind {
    /// Which way it blows and how fast between its gusts, m/s.
    pub velocity: Vec3,
    /// How much a gust adds to it, as a share of it.
    pub gust_amplitude: f32,
    /// Gusts per second, at one place.
    pub gust_frequency: f32,
    /// Metres between two gusts. 0: it has none.
    pub gust_size: f32,
}

impl Wind {
    /// How fast its gusts go, m/s: one after another passes a place as often
    /// as they come.
    pub fn travel(&self) -> Vec3 {
        let metres = gusts::whole_metres(self.gust_size) as f32;
        self.velocity.normalize_or_zero() * (metres * self.gust_frequency)
    }
}

/// The air of a level at one moment: its wind, and where the gusts are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Air {
    pub wind: Wind,
    /// How far the gusts have gone, m.
    pub carried: DVec3,
}

/// The air of the level in `world` now, to ask for the wind at many places
/// ([`Air::at`]). None where [`wind`] is.
pub fn air(world: &World) -> Option<Air> {
    let registration = pulsar_plugins::registered::<WindRegistration>().next()?;
    Some(Air {
        wind: (registration.wind)(world)?,
        carried: (registration.carried)(world),
    })
}

/// The wind at `place` in `world`, with its gusts, m/s: none without a wind.
pub fn wind_at(world: &World, place: DVec3) -> Vec3 {
    air(world).map_or(Vec3::ZERO, |air| air.at(place))
}

/// The wind of the level in `world`. None in one without: then each thing has
/// its own, if any. A calm one is a wind.
pub fn wind(world: &World) -> Option<Wind> {
    pulsar_plugins::registered::<WindRegistration>()
        .next()
        .and_then(|registration| (registration.wind)(world))
}

/// The changes in `world` that can change [`wind`]'s answer. None where no
/// plugin has a wind.
pub fn watch(world: &World) -> Option<ChangeCursor> {
    pulsar_plugins::registered::<WindRegistration>()
        .next()
        .map(|registration| (registration.watch)(world))
}

/// A plugin's wind. One of them in a project has one.
pub struct WindRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// The scene's wind, if this plugin has one in it. Asked every frame.
    pub wind: fn(&World) -> Option<Wind>,
    /// How far its gusts have gone, m.
    pub carried: fn(&World) -> DVec3,
    /// The changes that can change its answer.
    pub watch: fn(&World) -> ChangeCursor,
}

impl pulsar_plugins::Contribution for WindRegistration {
    const CATEGORY: &'static str = "scene.wind";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(WindRegistration);
