//! How the air of a level moves, and the clouds in it ([`clouds`]).
//!
//! A level has one wind. Whoever owns it tells what it is through a
//! [`WindRegistration`] of its plugin's root. Whatever sways, drifts or is
//! blown along asks [`wind`], so it names no kind. What only the GPU moves
//! reads the wind's rows in its scene rows instead.

pub mod clouds;

use glam::Vec3;
use pulsar_scenedb::{ChangeCursor, World};

/// The wind of a level, near its ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wind {
    /// Which way it blows and how fast, m/s.
    pub velocity: Vec3,
    /// How much a gust adds to it, as a share of it.
    pub gust_amplitude: f32,
    /// Gusts per second.
    pub gust_frequency: f32,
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
