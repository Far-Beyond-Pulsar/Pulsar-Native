//! Lightning: what lights the clouds and the ground for a moment, thunders
//! some seconds later and may hit what stands under it.
//!
//! Whoever owns the weather tells of its flashes through a
//! [`LightningRegistration`] of its plugin's root. They are not kept anywhere:
//! which there are follows from the weather and its clock, so every player of a
//! game sees the same ones.

use std::ops::Range;

use glam::DVec3;
use pulsar_scenedb::World;

/// One flash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flash {
    /// No other flash of the level has the same. The shape of its bolt and how
    /// it flickers follow from it.
    pub seed: u64,
    /// Seconds since it began.
    pub age: f32,
    /// The middle of it, in the clouds.
    pub at: DVec3,
    /// Where it goes to the planet's ground, at height 0. What stands higher on
    /// the way from `at` is hit instead. None for one that stays in the clouds,
    /// as three of four do.
    pub ground: Option<DVec3>,
    /// How strong it is: 1 is the usual one.
    pub strength: f32,
}

/// Light of a usual flash in every direction, in the unit of a point light's
/// intensity times s. A level's sun and moon are not as far apart as real ones,
/// so neither is lightning: 3 km away it lights the ground some ten times
/// as the full moon does, and by day a tenth as much as the sun.
const LIGHT: f32 = 1.6e5;
/// Seconds in which the light of a stroke falls to a third.
const FADES: f32 = 0.02;
/// Seconds from one stroke to the next, as the mean.
const APART: f32 = 0.06;
/// Strokes at most.
const STROKES: u32 = 8;

impl Flash {
    /// Seconds after which there is no light of it left.
    pub const LASTS: f32 = 1.0;
    /// m/s of its thunder.
    pub const THUNDER: f64 = 340.0;

    /// Its strokes: the seconds after which each begins, and how strong it is next
    /// to the first, which is the strongest.
    pub fn strokes(&self) -> impl Iterator<Item = (f32, f32)> + use<> {
        let mut draws = self.seed;
        let mut draw = move || {
            draws = mixed(draws);
            (draws >> 40) as f32 / (1u64 << 24) as f32
        };
        let (mut stroke, mut next) = (0, 0.0);
        std::iter::from_fn(move || {
            if stroke == STROKES {
                return None;
            }
            let part = if stroke == 0 { 1.0 } else { 0.3 + 0.4 * draw() };
            let began = next;
            next += APART * (0.5 + draw());
            // After each one of four is the last.
            stroke = if draw() < 0.25 { STROKES } else { stroke + 1 };
            Some((began, part))
        })
    }

    /// Its light now in every direction, as a point light's intensity, before the
    /// clouds take any of it. It flickers: a flash is some strokes along one way.
    pub fn light(&self) -> f32 {
        let (mut light, mut all) = (0.0, 0.0);
        for (began, part) in self.strokes() {
            all += part;
            let since = self.age - began;
            if since >= 0.0 {
                light += part * (-since / FADES).exp() / FADES;
            }
        }
        let over = self.age >= Self::LASTS || self.age < 0.0;
        if over {
            0.0
        } else {
            self.strength * LIGHT * light / all
        }
    }
}

/// Another number for each `seed`, with no pattern in them (SplitMix64).
fn mixed(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Puts the flashes into `into` that are up to `reach` metres from `place` and
/// whose ages are in `ages`, seconds. For those that are new, ask for the ages
/// from 0 to the seconds of the frame; for those that are heard now, for the
/// ages that [`Flash::THUNDER`] takes. There are none while no game is played.
pub fn around(world: &World, place: DVec3, reach: f64, ages: Range<f32>, into: &mut Vec<Flash>) {
    if !place.is_finite() || !(reach > 0.0 && ages.start < ages.end) {
        return;
    }
    if let Some(lightning) = pulsar_plugins::registered::<LightningRegistration>().next() {
        (lightning.around)(world, place, reach, ages, into);
    }
}

/// Puts the flashes near a place and of some ages into a list ([`around`]).
pub type Around = fn(&World, DVec3, f64, Range<f32>, &mut Vec<Flash>);

/// A plugin's lightning. One of them in a project has some.
pub struct LightningRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    pub around: Around,
}

impl pulsar_plugins::Contribution for LightningRegistration {
    const CATEGORY: &'static str = "scene.lightning";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(LightningRegistration);

#[cfg(test)]
mod tests {
    use super::*;

    /// However it flickers, a flash gives the light that it has, and all of it
    /// before it is over.
    #[test]
    fn a_flash_gives_its_light_and_is_over() {
        for seed in 0..200 {
            let mut flash = Flash {
                seed,
                age: 0.0,
                at: DVec3::ZERO,
                ground: None,
                strength: 2.0,
            };
            let step = 0.000_5;
            let mut light = 0.0;
            while flash.age < Flash::LASTS {
                light += flash.light() * step;
                flash.age += step;
            }
            let share = light / (2.0 * LIGHT);
            assert!((share - 1.0).abs() < 0.03, "flash {seed} gives {share}");
            assert_eq!(flash.light(), 0.0);
        }
    }
}
