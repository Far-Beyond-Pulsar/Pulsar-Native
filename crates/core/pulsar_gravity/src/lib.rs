//! Which way is down, and how strongly things are pulled there.
//!
//! A level has one direction of gravity, a setting. Something big and round,
//! a planet, pulls toward its own centre instead, as far as it reaches: a
//! [`Well`]. Whoever owns such things tells where they are through a
//! [`GravityRegistration`] of its plugin's root. Whatever falls, stands or
//! looks for the way up asks [`Gravity::at`], so it names no kind.
//!
//! A level without wells has its one direction everywhere.

use glam::DVec3;
use pulsar_component_lifecycle::SessionScope;
use pulsar_scenedb::{Entity, World};

/// The gravity of a level that sets none (World Settings' default), m/s².
pub const LEVEL: DVec3 = DVec3::new(0.0, -9.81, 0.0);

/// The share of a well's reach over which its pull ends.
const FADE: f64 = 0.2;

/// Something that pulls toward its centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Well {
    /// What pulls. What is in the air above it goes where it goes.
    pub object: Entity,
    /// Its centre in the world.
    pub centre: DVec3,
    /// The radius of its ground, m.
    pub radius: f64,
    /// The pull at that radius, m/s². Above, it falls with the square of the
    /// distance; below, in line with it, to nothing at the centre.
    pub pull: f64,
    /// How far from the centre it pulls at all, m. The last fifth of the way
    /// it gives over to the level's gravity.
    pub reach: f64,
}

impl Well {
    /// Its pull at `p` before it fades, and how much of it is left there (1:
    /// all of it; 0: out of reach).
    fn at(&self, p: DVec3) -> (DVec3, f64) {
        let toward = self.centre - p;
        let distance = toward.length();
        let share = ((self.reach - distance) / (FADE * self.reach)).clamp(0.0, 1.0);
        if !(share > 0.0 && distance > 0.0 && self.radius > 0.0) {
            // At the very centre nothing pulls, and the level's gravity does
            // not reach.
            return (DVec3::ZERO, if share > 0.0 { share } else { 0.0 });
        }
        let from_ground = distance / self.radius;
        let strength = self.pull * from_ground.min(from_ground.powi(-2));
        // Eased, so nothing jolts where it starts and ends.
        let share = share * share * (3.0 - 2.0 * share);
        (toward / distance * strength, share)
    }
}

/// A scene's gravity.
#[derive(Clone, Debug, PartialEq)]
pub struct Gravity {
    /// The level's own, where no well reaches, m/s².
    pub level: DVec3,
    pub wells: Vec<Well>,
}

impl Default for Gravity {
    fn default() -> Self {
        Self::level(LEVEL)
    }
}

impl Gravity {
    /// One direction everywhere.
    pub fn level(level: DVec3) -> Self {
        Self {
            level,
            wells: Vec::new(),
        }
    }

    /// The gravity of the level `scope` plays, in `world` as it is now.
    pub fn of(world: &World, scope: &SessionScope) -> Self {
        Self {
            level: level(scope),
            wells: wells(world),
        }
    }

    /// Whether it is the same everywhere.
    pub fn is_uniform(&self) -> bool {
        self.wells.is_empty()
    }

    /// The acceleration of a falling body at `p` (world), m/s². Wells add up;
    /// the level's gravity acts where none is.
    pub fn at(&self, p: DVec3) -> DVec3 {
        let (mut pull, mut most) = (DVec3::ZERO, 0.0f64);
        for well in &self.wells {
            let (acceleration, share) = well.at(p);
            pull += acceleration * share;
            most = most.max(share);
        }
        pull + self.level * (1.0 - most)
    }

    /// What pulls the most at `p`; none where that is the level.
    pub fn puller(&self, p: DVec3) -> Option<&Well> {
        let (mut puller, mut strongest, mut most) = (None, 0.0f64, 0.0f64);
        for well in &self.wells {
            let (acceleration, share) = well.at(p);
            let strength = acceleration.length() * share;
            if strength > strongest {
                (puller, strongest) = (Some(well), strength);
            }
            most = most.max(share);
        }
        puller.filter(|_| strongest > self.level.length() * (1.0 - most))
    }

    /// Which way is up at `p`; none where nothing pulls.
    pub fn up(&self, p: DVec3) -> Option<DVec3> {
        (-self.at(p)).try_normalize()
    }
}

/// The level's gravity in the session's settings: `[x, y, z]` (the World
/// Settings vector) or `{x, y, z}`; [`LEVEL`] when absent.
pub fn level(scope: &SessionScope) -> DVec3 {
    let Some(value) = scope.setting("gravity") else {
        return LEVEL;
    };
    let component = |index: usize, key: &str| {
        value
            .get(index)
            .or_else(|| value.get(key))
            .and_then(serde_json::Value::as_f64)
    };
    match (component(0, "x"), component(1, "y"), component(2, "z")) {
        (Some(x), Some(y), Some(z)) => DVec3::new(x, y, z),
        _ => LEVEL,
    }
}

/// A plugin's centres of gravity.
pub struct GravityRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's wells. Asked every frame.
    pub wells: fn(&World, &mut Vec<Well>),
}

impl pulsar_plugins::Contribution for GravityRegistration {
    const CATEGORY: &'static str = "scene.gravity";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(GravityRegistration);

/// Every well in the scene.
pub fn wells(world: &World) -> Vec<Well> {
    let mut wells = Vec::new();
    for registration in pulsar_plugins::registered::<GravityRegistration>() {
        (registration.wells)(world, &mut wells);
    }
    wells
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH: Well = Well {
        object: Entity::DANGLING,
        centre: DVec3::new(1e7, 0.0, 0.0),
        radius: 6.4e6,
        pull: 9.81,
        reach: 2e7,
    };

    fn gravity(level: DVec3, wells: &[Well]) -> Gravity {
        Gravity {
            level,
            wells: wells.to_vec(),
        }
    }

    #[test]
    fn a_level_without_wells_pulls_one_way_everywhere() {
        let g = Gravity::default();
        assert!(g.is_uniform());
        for p in [DVec3::ZERO, DVec3::splat(1e9)] {
            assert_eq!(g.at(p), LEVEL);
            assert_eq!(g.up(p), Some(DVec3::Y));
        }
    }

    #[test]
    fn a_planet_pulls_to_its_centre_from_every_side() {
        let g = gravity(LEVEL, &[EARTH]);
        for side in [DVec3::X, DVec3::Y, DVec3::Z] {
            for side in [side, -side] {
                let p = EARTH.centre + side * EARTH.radius;
                assert!((g.at(p) + side * EARTH.pull).length() < 1e-6, "{side}");
                assert!((g.up(p).unwrap() - side).length() < 1e-9, "{side}");
                // Twice as far: a quarter. Half as deep: half.
                let far = g.at(EARTH.centre + side * EARTH.radius * 2.0);
                assert!((far.length() - EARTH.pull / 4.0).abs() < 1e-6);
                let deep = g.at(EARTH.centre + side * EARTH.radius * 0.5);
                assert!((deep.length() - EARTH.pull / 2.0).abs() < 1e-6);
            }
        }
        assert_eq!(g.at(EARTH.centre), DVec3::ZERO);
        assert_eq!(g.up(EARTH.centre), None);
    }

    #[test]
    fn a_planets_pull_gives_over_to_the_levels_without_a_step() {
        let g = gravity(LEVEL, &[EARTH]);
        assert_eq!(g.at(EARTH.centre + DVec3::Y * EARTH.reach), LEVEL);
        let at = |k: f64| g.at(EARTH.centre + DVec3::X * EARTH.reach * k);
        let step = 1e-3;
        for i in 700..1100 {
            let k = f64::from(i) * step;
            assert!((at(k + step) - at(k)).length() < 0.2, "at {k} of the reach");
        }
    }

    #[test]
    fn between_two_planets_both_pull() {
        let moon = Well {
            object: Entity::DANGLING,
            centre: DVec3::new(-1e7, 0.0, 0.0),
            radius: 1.7e6,
            pull: 1.62,
            reach: 1.9e7,
        };
        let g = gravity(DVec3::ZERO, &[EARTH, moon]);
        let up = |x: f64| g.up(DVec3::new(x, 0.0, 0.0)).unwrap().x;
        // On the moon's near side its own ground is down.
        assert!(up(moon.centre.x + moon.radius) > 0.99);
        // Halfway the larger planet wins.
        assert!(up(0.0) < -0.99);
    }

    #[test]
    fn what_pulls_the_most_is_known_and_a_level_is_nobody() {
        let moon = Well {
            object: Entity::DANGLING,
            centre: DVec3::new(-1e7, 0.0, 0.0),
            radius: 1.7e6,
            pull: 1.62,
            reach: 1.0e7,
        };
        let g = gravity(LEVEL, &[EARTH, moon]);
        let on = |well: &Well| g.puller(well.centre + DVec3::Y * well.radius);
        assert_eq!(on(&EARTH), Some(&EARTH));
        assert_eq!(on(&moon), Some(&moon));
        assert_eq!(g.puller(DVec3::splat(1e9)), None);
        // At the edge of its reach the level pulls more.
        assert_eq!(g.puller(moon.centre - DVec3::X * 9.9e6), None);
        assert_eq!(Gravity::default().puller(DVec3::ZERO), None);
    }

    #[test]
    fn a_well_without_size_or_reach_is_no_trouble() {
        let p = DVec3::new(3.0, 4.0, 0.0);
        for well in [
            Well {
                radius: 0.0,
                ..EARTH
            },
            Well {
                reach: 0.0,
                ..EARTH
            },
            Well { centre: p, ..EARTH },
        ] {
            assert!(gravity(LEVEL, &[well]).at(p).is_finite(), "{well:?}");
        }
    }
}
