//! What lies on the ground under a tread: snow, mud, sand, water, ice, or
//! whatever else a plugin has there.
//!
//! Whoever walks or drives asks how deep it would sink where it is
//! ([`SoftGrounds::at`]) and goes slower for it; whoever has the soft ground
//! answers ([`SoftGround`]), and neither names the other. It is asked for on
//! the reader's thread, so a source answers from what it can share.

use std::sync::Arc;

use glam::{DVec3, Vec3};
use pulsar_scenedb::World;

/// What presses on the ground, and where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Foot {
    /// Where, in the world.
    pub place: DVec3,
    /// Which way the solid ground faces there.
    pub normal: Vec3,
    /// How hard, N/m².
    pub pascals: f32,
}

/// Whether nothing solid is over a foot. Only asked where it matters, as
/// where rain fell: it costs a ray.
pub type IsOpen<'a> = &'a dyn Fn() -> bool;

/// The [`Soft::surface`] that who walks slides on.
pub const ICE: &str = "ice";

/// The soft ground at a place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Soft {
    /// How deep it lies on what is solid, metres. 0: none lies there.
    pub depth: f32,
    /// How far what was asked for sinks in it, metres: less where something
    /// trod before, for that is firm.
    pub sinks: f32,
    /// 0 is dry, 1 soaked.
    pub wet: f32,
    /// What it is, by the name physics materials give it (`snow`, `mud`,
    /// `sand`, `ice`, `water`): tires and sounds know such names. Empty where
    /// none lies, and where the ground is only wet.
    pub surface: &'static str,
    /// What holds in it against a push along the ground, as a share of what
    /// does on dry, hard ground. For who does not know `surface` better.
    /// Where nothing sinks in it, that ground still counts too.
    pub grip: f32,
}

impl Default for Soft {
    /// None lies there.
    fn default() -> Self {
        Self {
            depth: 0.0,
            sinks: 0.0,
            wet: 0.0,
            surface: "",
            grip: 1.0,
        }
    }
}

/// Soft ground of a scene.
pub trait SoftGround: Send + Sync {
    /// What lies under `foot`. `None` where it is not known (yet): whoever
    /// asks keeps to what it was told last.
    fn at(&self, foot: &Foot, is_open: IsOpen<'_>) -> Option<Soft>;
}

/// The soft grounds of a scene as they are now.
#[derive(Clone, Default)]
pub struct SoftGrounds(pub Vec<Arc<dyn SoftGround>>);

impl SoftGrounds {
    pub fn of(world: &World) -> Self {
        let mut grounds = Self::default();
        for registration in pulsar_plugins::registered::<SoftGroundRegistration>() {
            (registration.grounds)(world, &mut grounds.0);
        }
        grounds
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The one of them under `foot` that it sinks deepest in, or that lies
    /// highest where it sinks in none.
    pub fn at(&self, foot: &Foot, is_open: IsOpen<'_>) -> Option<Soft> {
        let there = self.0.iter().filter_map(|ground| ground.at(foot, is_open));
        let deeper = |a: f32, b: f32| a.total_cmp(&b);
        there.max_by(|a, b| deeper(a.sinks, b.sinks).then(deeper(a.depth, b.depth)))
    }
}

/// A plugin's soft ground.
pub struct SoftGroundRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's soft grounds. Asked every frame.
    pub grounds: fn(&World, &mut Vec<Arc<dyn SoftGround>>),
}

impl pulsar_plugins::Contribution for SoftGroundRegistration {
    const CATEGORY: &'static str = "scene.soft_ground";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SoftGroundRegistration);

/// How fast a person walks who sinks in by `sinks` metres, as a share of how
/// fast on firm ground for the same effort.
///
/// Walking takes more work the deeper the foot goes: by 8.2 percent of what
/// it takes on a road for each centimetre, over the 1.3 times that loose
/// ground takes at all (Pandolf, Haisman and Goldman, "Metabolic energy
/// expenditure and terrain coefficients for walking on snow", Ergonomics
/// 1976). The work of walking goes with the square of the speed.
pub fn walks(sinks: f32) -> f32 {
    (1.0 + 8.2 / 1.3 * sinks.max(0.0)).sqrt().recip()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lies(f64, Soft);

    impl SoftGround for Lies {
        fn at(&self, foot: &Foot, _: IsOpen<'_>) -> Option<Soft> {
            (foot.place.x < self.0).then_some(self.1)
        }
    }

    #[test]
    fn the_deepest_is_what_one_sinks_in() {
        let soft = |sinks| Soft {
            depth: 0.5,
            sinks,
            ..Soft::default()
        };
        let grounds: Vec<Arc<dyn SoftGround>> = vec![
            Arc::new(Lies(10.0, soft(0.1))),
            Arc::new(Lies(5.0, soft(0.3))),
        ];
        let grounds = SoftGrounds(grounds);
        let at = |grounds: &SoftGrounds, x| {
            let foot = Foot {
                place: DVec3::X * x,
                normal: Vec3::Y,
                pascals: 3.0e4,
            };
            grounds.at(&foot, &|| true)
        };
        let sinks = |x| at(&grounds, x).map(|soft| soft.sinks);
        assert_eq!(
            [sinks(0.0), sinks(7.0), sinks(20.0)],
            [Some(0.3), Some(0.1), None]
        );
        // A trodden path in the snow is over the puddle below it.
        let lies = |depth, surface| Soft {
            depth,
            surface,
            ..Soft::default()
        };
        let firm: [Arc<dyn SoftGround>; 2] = [
            Arc::new(Lies(10.0, lies(0.1, "snow"))),
            Arc::new(Lies(10.0, lies(0.008, "water"))),
        ];
        let top = at(&SoftGrounds(firm.to_vec()), 0.0);
        assert_eq!(top.map(|soft| soft.surface), Some("snow"));
    }

    #[test]
    fn deep_snow_is_slow() {
        assert_eq!(walks(0.0), 1.0);
        assert!((walks(0.2) - 0.66).abs() < 0.01 && walks(0.4) < 0.55);
    }
}
