//! Whether a point is in a liquid, how deep, and how it flows there.
//!
//! What floats, swims or sinks needs one answer, whoever the liquid belongs to.
//! Its owner tells where it is through a [`LiquidsRegistration`] of its
//! plugin's root: a level surface ([`Surface`]), flat or round a planet, as far
//! as it reaches ([`Basin`]), or one that is simulated ([`LiveLiquid`]). Whatever
//! asks reads [`Liquids::at`], so it names no kind. Where a simulated one is, it is
//! the answer; elsewhere the deepest of the others is.
//!
//! A simulated one can also be told what stands in it, and makes room
//! ([`LiveLiquid::make_room`]), and it can take over one that lies still
//! ([`LiveLiquid::has`]).
//!
//! The surface of a liquid may have waves on it that its level does not tell of
//! ([`Swell`]): those of the wind on a sea. What is moved by the water asks for them
//! too ([`Liquids::with_waves`]). What wants to know where the water is, and not where
//! it is right now, does not ([`Liquids::of`]).
//!
//! A liquid that lies still fills everything under its surface, a cave too: it does
//! not know what is solid. A simulated one does, so while a game plays and one has
//! taken a sea over, a cave with no way to that sea is dry.

use std::sync::Arc;

use glam::{DQuat, DVec3};
use pulsar_scenedb::{Entity, World};

/// Which liquid it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Liquid(pub u64);

impl Liquid {
    /// The one of this name, the same in every build.
    pub const fn named(name: &str) -> Self {
        // FNV-1a.
        let (bytes, mut hash, mut i) = (name.as_bytes(), 0xcbf2_9ce4_8422_2325u64, 0);
        while i < bytes.len() {
            hash = (hash ^ bytes[i] as u64).wrapping_mul(0x0100_0000_01b3);
            i += 1;
        }
        Self(hash)
    }
}

/// Where a liquid's surface is, at rest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surface {
    /// At this height, +Y up.
    Flat(f64),
    /// This far from the centre of a planet: up is away from it.
    Round { centre: DVec3, radius: f64 },
}

impl Surface {
    /// How far under the surface `p` is, negative over it, and which way is up
    /// there.
    fn depth(&self, p: DVec3) -> (f64, DVec3) {
        match *self {
            Self::Flat(height) => (height - p.y, DVec3::Y),
            Self::Round { centre, radius } => {
                let out = p - centre;
                let distance = out.length();
                (radius - distance, out.try_normalize().unwrap_or(DVec3::Y))
            }
        }
    }
}

/// The box a lake is in: it ends at the sides and at the floor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Basin {
    pub middle: DVec3,
    /// Its own +Y is up.
    pub rotation: DQuat,
    pub half: DVec3,
}

impl Basin {
    /// How far `p` is from the nearest side and from the floor, negative
    /// outside. A basin has no lid: the surface is the top.
    fn room(&self, p: DVec3) -> f64 {
        let p = self.rotation.inverse() * (p - self.middle);
        let sides = self.half - p.abs();
        sides.x.min(sides.z).min(p.y + self.half.y)
    }
}

/// A liquid that lies still, or flows the same everywhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pool {
    /// Whose it is.
    pub object: Entity,
    pub liquid: Liquid,
    pub surface: Surface,
    /// None: everywhere under its surface.
    pub basin: Option<Basin>,
    /// How it flows, m/s.
    pub flow: DVec3,
    /// What a cubic metre of it weighs, kg.
    pub density: f64,
}

/// What the liquid at a point is like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wet {
    /// Whose it is.
    pub object: Entity,
    pub liquid: Liquid,
    /// How far under the surface, m. Negative over it: the point is in the air
    /// above it.
    pub depth: f64,
    /// How far from where it ends otherwise, a side or the floor of its
    /// basin, m.
    pub room: f64,
    /// Which way the surface is.
    pub up: DVec3,
    /// m/s.
    pub flow: DVec3,
    /// kg/m³.
    pub density: f64,
}

impl Pool {
    /// The liquid under, at or over `p`; none beside it.
    pub fn at(&self, p: DVec3) -> Option<Wet> {
        let room = self.basin.map_or(f64::INFINITY, |basin| basin.room(p));
        let (depth, up) = self.surface.depth(p);
        (room >= 0.0).then_some(Wet {
            object: self.object,
            liquid: self.liquid,
            depth,
            room,
            up,
            flow: self.flow,
            density: self.density,
        })
    }

    /// Whether any of it may be within `reach` of `p`.
    pub fn is_near(&self, p: DVec3, reach: f64) -> bool {
        self.surface.depth(p).0 > -reach && self.basin.is_none_or(|basin| basin.room(p) > -reach)
    }
}

/// A part of something solid: the box around it, along the world's axes, and
/// how much of that is solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolidPart {
    pub centre: DVec3,
    /// Half the box's sides, m.
    pub half: DVec3,
    /// m³.
    pub volume: f64,
}

/// Something that floats, sinks or is moved: a crate, a boat, a lift. It is
/// told apart from others so that a liquid can see how deep it stands as one.
pub type Solid = Vec<SolidPart>;

/// A liquid that moves as a simulation has it. It is shared with the reader's
/// thread and answers there.
///
/// One is also read on other threads, later than it was asked for, with points
/// placed in the world as it was then. What places them on something that
/// moves, such as a planet, keeps where that was.
pub trait LiveLiquid: Send + Sync {
    /// Whether any of it may be within `reach` of `p`. Asked for every body.
    fn is_near(&self, p: DVec3, reach: f64) -> bool;

    /// The liquid under, at or over each of `points`, in their order: sets
    /// those where it has any, and leaves the others as they are.
    fn read(&self, points: &[DVec3], wet: &mut [Option<Wet>]);

    /// Whether `pool` is a part of it, a sea it takes over: then it answers for
    /// that too, and the pool does not.
    fn has(&self, _pool: &Pool) -> bool {
        false
    }

    /// Makes room for the solids in it, in place of those of the last call.
    /// Whoever moves the scene's bodies says so every frame, and for all of
    /// them, those at rest too. A liquid may only do it later.
    fn make_room(&self, solids: Vec<Solid>);
}

/// What waves do to the liquid at a place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lift {
    /// How much farther under the surface the place is than without them, m.
    pub height: f64,
    /// How the liquid goes there because of them, m/s.
    pub flow: DVec3,
}

/// The waves on a pool.
pub trait Waves: Send + Sync {
    /// The highest that they get over the level of the pool, m.
    fn highest(&self) -> f64;

    /// What they do at each place, which is given with how far under the level it is
    /// (negative over it), in their order.
    fn read(&self, places: &[(DVec3, f64)], lifts: &mut [Lift]);
}

/// A pool with waves on it.
#[derive(Clone)]
pub struct Swell {
    pub on: Pool,
    pub waves: Arc<dyn Waves>,
}

/// Where a simulated liquid is this far from the level of the pool it took over, m,
/// the pool's waves begin to end, and where it is one more they have ended: it is in
/// a canal or a cave.
const OWN_LEVEL: f64 = 1.0;

/// A scene's liquids.
#[derive(Clone, Default)]
pub struct Liquids {
    pub still: Vec<Pool>,
    pub live: Vec<Arc<dyn LiveLiquid>>,
    /// The waves on them. None unless they were asked for.
    pub waves: Vec<Swell>,
}

impl Liquids {
    /// The liquids in `world` as they are now.
    pub fn of(world: &World) -> Self {
        let mut liquids = Self::placed(world);
        let live = &liquids.live;
        liquids
            .still
            .retain(|pool| !live.iter().any(|live| live.has(pool)));
        liquids
    }

    /// The liquids in `world` as they are now, with the waves on them: for what floats
    /// or swims.
    pub fn with_waves(world: &World) -> Self {
        let mut liquids = Self::of(world);
        for registration in pulsar_plugins::registered::<WavesRegistration>() {
            (registration.waves)(world, &mut liquids.waves);
        }
        liquids
    }

    /// The liquids that `world` was given, those that a simulated one took over
    /// too.
    pub fn placed(world: &World) -> Self {
        let mut liquids = Self::default();
        for registration in pulsar_plugins::registered::<LiquidsRegistration>() {
            (registration.liquids)(world, &mut liquids);
        }
        liquids
    }

    pub fn is_empty(&self) -> bool {
        self.still.is_empty() && self.live.is_empty()
    }

    /// The liquid at `p`: a simulated one that it is in, or the one it is
    /// deepest in, or least far over. None where none is under it. It is in it
    /// where `depth` is positive.
    pub fn at(&self, p: DVec3) -> Option<Wet> {
        let mut wet = [None];
        self.read(&[p], &mut wet);
        wet[0]
    }

    /// [`Liquids::at`] of each of `points`, in their order.
    pub fn read(&self, points: &[DVec3], wet: &mut [Option<Wet>]) {
        self.read_at_rest(points, wet);
        self.each_lift(points, wet, |_, wet, lift| {
            wet.depth += lift.height;
            wet.flow += lift.flow;
        });
    }

    /// [`Liquids::read`] without the waves, and what they do at each of `points`.
    pub fn read_apart(&self, points: &[DVec3], wet: &mut [Option<Wet>]) -> Vec<Lift> {
        self.read_at_rest(points, wet);
        let mut lifts = vec![Lift::default(); points.len()];
        self.each_lift(points, wet, |at, _, lift| lifts[at] = lift);
        lifts
    }

    fn read_at_rest(&self, points: &[DVec3], wet: &mut [Option<Wet>]) {
        wet.fill(None);
        for live in &self.live {
            live.read(points, wet);
        }
        for (&p, wet) in points.iter().zip(&mut *wet) {
            if wet.is_some_and(|wet| wet.depth > 0.0) {
                continue;
            }
            let still = self.still.iter().filter_map(|pool| pool.at(p));
            *wet = still.chain(*wet).max_by(|a, b| a.depth.total_cmp(&b.depth));
        }
    }

    /// Hands `take` what the waves do to each of `wet`, which is without them.
    fn each_lift(
        &self,
        points: &[DVec3],
        wet: &mut [Option<Wet>],
        mut take: impl FnMut(usize, &mut Wet, Lift),
    ) {
        if self.waves.is_empty() {
            return;
        }
        // Which waves each is in, and how much of them it has.
        let of = |p: DVec3, wet: &Wet| {
            let swells = self.waves.iter().enumerate();
            let off = swells.filter_map(|(index, swell)| {
                let own = swell.on.at(p).filter(|own| own.liquid == wet.liquid)?;
                Some((index, (own.depth - wet.depth).abs()))
            });
            let (index, off) = off.min_by(|(_, a), (_, b)| a.total_cmp(b))?;
            let share = (1.0 + OWN_LEVEL - off).clamp(0.0, 1.0);
            (share > 0.0).then_some((index, share))
        };
        let found: Vec<_> = { points.iter().zip(&*wet) }
            .map(|(&p, wet)| wet.as_ref().and_then(|wet| of(p, wet)))
            .collect();
        let (mut places, mut lifts) = (Vec::new(), Vec::new());
        for (index, swell) in self.waves.iter().enumerate() {
            let is_in = |found: &Option<(usize, f64)>| found.is_some_and(|(its, _)| its == index);
            places.clear();
            for ((&p, wet), found) in points.iter().zip(&*wet).zip(&found) {
                if let Some(wet) = wet.as_ref().filter(|_| is_in(found)) {
                    places.push((p, wet.depth));
                }
            }
            if places.is_empty() {
                continue;
            }
            lifts.clear();
            lifts.resize(places.len(), Lift::default());
            swell.waves.read(&places, &mut lifts);
            let mut lifts = lifts.iter();
            for (at, (wet, found)) in wet.iter_mut().zip(&found).enumerate() {
                let (Some((its, share)), Some(wet)) = (found, wet) else {
                    continue;
                };
                if *its == index
                    && let Some(lift) = lifts.next()
                {
                    take(
                        at,
                        wet,
                        Lift {
                            height: lift.height * share,
                            flow: lift.flow * *share,
                        },
                    );
                }
            }
        }
    }

    /// Tells `live`, one of these, what stands in it ([`LiveLiquid::make_room`]). It
    /// knows of no waves, so a boat on a crest is as deep in it as in the crest.
    pub fn make_room(&self, live: &dyn LiveLiquid, mut solids: Vec<Solid>) {
        if !self.waves.is_empty() {
            // A solid as a whole: it keeps its shape.
            let middle = |solid: &Solid| {
                let sum: DVec3 = solid.iter().map(|part| part.centre).sum();
                sum / solid.len().max(1) as f64
            };
            let points: Vec<DVec3> = solids.iter().map(middle).collect();
            let mut wet = vec![None; points.len()];
            live.read(&points, &mut wet);
            let mut lowered = vec![DVec3::ZERO; points.len()];
            self.each_lift(&points, &mut wet, |at, wet, lift| {
                lowered[at] = wet.up * lift.height;
            });
            for (solid, lowered) in solids.iter_mut().zip(lowered) {
                for part in solid {
                    part.centre -= lowered;
                }
            }
        }
        live.make_room(solids);
    }

    /// Whether any may be within `reach` of `p`.
    pub fn is_near(&self, p: DVec3, reach: f64) -> bool {
        let highest = self.waves.iter().map(|swell| swell.waves.highest());
        let reach = reach + highest.fold(0.0, f64::max);
        self.still.iter().any(|pool| pool.is_near(p, reach))
            || self.live.iter().any(|pool| pool.is_near(p, reach))
    }
}

/// The waves that a plugin has on its liquids.
pub struct WavesRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the waves as they are now. Asked every tick.
    pub waves: fn(&World, &mut Vec<Swell>),
}

impl pulsar_plugins::Contribution for WavesRegistration {
    const CATEGORY: &'static str = "scene.liquid_waves";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(WavesRegistration);

/// A plugin's liquids.
pub struct LiquidsRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the scene's liquids. Asked every frame.
    pub liquids: fn(&World, &mut Liquids),
}

impl pulsar_plugins::Contribution for LiquidsRegistration {
    const CATEGORY: &'static str = "scene.liquids";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(LiquidsRegistration);

#[cfg(test)]
mod tests {
    use super::*;

    const OCEAN: Pool = Pool {
        object: Entity::DANGLING,
        liquid: Liquid::named("brine"),
        surface: Surface::Flat(2.0),
        basin: None,
        flow: DVec3::ZERO,
        density: 1000.0,
    };
    const CENTRE: DVec3 = DVec3::new(1e7, 0.0, 0.0);
    const SEA: Pool = Pool {
        surface: Surface::Round {
            centre: CENTRE,
            radius: 6.4e6,
        },
        ..OCEAN
    };

    /// 20 m by 10 m and 4 m deep around `middle`, its surface 1 m under the
    /// rim.
    fn pool(middle: DVec3, rotation: DQuat, surface: Surface) -> Pool {
        Pool {
            surface,
            basin: Some(Basin {
                middle,
                rotation,
                half: DVec3::new(10.0, 2.0, 5.0),
            }),
            ..OCEAN
        }
    }

    #[test]
    fn an_ocean_is_everywhere_under_its_level() {
        for side in [DVec3::ZERO, DVec3::X * 1e6, DVec3::Z * -1e6] {
            let at = |y: f64| OCEAN.at(side + DVec3::Y * y).unwrap();
            assert_eq!(at(-100.0).depth, 102.0);
            assert_eq!(at(3.0).depth, -1.0);
            assert_eq!(at(0.0).up, DVec3::Y);
            assert_eq!(at(0.0).room, f64::INFINITY);
        }
    }

    #[test]
    fn a_sea_is_as_deep_on_every_side_of_its_planet() {
        let sides = [DVec3::X, DVec3::Y, DVec3::Z, DVec3::ONE.normalize()];
        for side in sides.into_iter().flat_map(|side| [side, -side]) {
            let at = |height: f64| SEA.at(CENTRE + side * (6.4e6 + height)).unwrap();
            assert!((at(-3.0).depth - 3.0).abs() < 1e-6, "{side}");
            assert!((at(5.0).depth + 5.0).abs() < 1e-6, "{side}");
            assert!((at(-3.0).up - side).length() < 1e-9, "{side}");
        }
        let middle = SEA.at(CENTRE).unwrap();
        assert!(middle.up.is_normalized() && middle.depth == 6.4e6);
    }

    #[test]
    fn a_pool_ends_at_its_sides_and_floor() {
        let pool = pool(DVec3::ZERO, DQuat::IDENTITY, Surface::Flat(1.0));
        let at = |x: f64, y: f64, z: f64| pool.at(DVec3::new(x, y, z));
        assert_eq!(at(0.0, 0.0, 0.0).unwrap().depth, 1.0);
        assert_eq!(at(9.0, 0.0, 0.0).unwrap().room, 1.0);
        assert_eq!(at(0.0, -1.5, 0.0).unwrap().room, 0.5);
        for outside in [at(10.1, 0.0, 0.0), at(0.0, 0.0, -5.1), at(0.0, -2.1, 0.0)] {
            assert_eq!(outside, None);
        }
        // In the air over it, higher than the rim too.
        assert_eq!(at(0.0, 9.0, 0.0).unwrap().depth, -8.0);
    }

    #[test]
    fn a_lake_on_a_planets_side_lies_as_the_ground_there() {
        let middle = CENTRE + DVec3::Z * 6.4e6;
        let turned = DQuat::from_rotation_arc(DVec3::Y, DVec3::Z);
        let radius = 6.4e6 + 1.0;
        let surface = Surface::Round {
            centre: CENTRE,
            radius,
        };
        let lake = pool(middle, turned, surface);
        assert!((lake.at(middle).unwrap().depth - 1.0).abs() < 1e-6);
        // Its long side is still along x.
        assert!(lake.at(middle + DVec3::X * 9.0).is_some());
        assert!(lake.at(middle + DVec3::Y * 9.0).is_none());
        assert!(
            lake.at(middle - DVec3::Z * 3.0).is_none(),
            "under its floor"
        );
    }

    #[test]
    fn of_two_pools_the_deeper_one_counts() {
        let high = pool(DVec3::Y * 10.0, DQuat::IDENTITY, Surface::Flat(11.0));
        let liquids = Liquids {
            still: vec![OCEAN, high],
            ..Liquids::default()
        };
        let depth = |x: f64, y: f64| liquids.at(DVec3::new(x, y, 0.0)).unwrap().depth;
        assert_eq!(depth(0.0, 10.0), 1.0, "in the pool, over the ocean");
        assert_eq!(depth(0.0, 0.0), 2.0, "under the pool, in the ocean");
        assert_eq!(depth(50.0, 10.0), -8.0, "beside the pool");
        assert_eq!(Liquids::default().at(DVec3::ZERO), None);
    }

    /// A wave of 1 m, simulated from x = 0 on.
    struct Wave;

    impl LiveLiquid for Wave {
        fn is_near(&self, p: DVec3, reach: f64) -> bool {
            p.x > -reach && p.y < 3.0 + reach
        }

        fn read(&self, points: &[DVec3], wet: &mut [Option<Wet>]) {
            for (p, wet) in points.iter().zip(wet) {
                if p.x >= 0.0 {
                    let surface = Surface::Flat(2.0 + p.x.sin());
                    *wet = Pool { surface, ..OCEAN }.at(*p);
                }
            }
        }

        fn make_room(&self, _: Vec<Solid>) {}
    }

    #[test]
    fn a_simulated_liquid_counts_where_it_is() {
        let liquids = Liquids {
            still: vec![OCEAN],
            live: vec![Arc::new(Wave)],
            ..Liquids::default()
        };
        let trough = 1.5 * std::f64::consts::PI;
        let points = [
            DVec3::new(trough, 0.0, 0.0),
            DVec3::new(-trough, 0.0, 0.0),
            DVec3::new(trough, 1.5, 0.0),
        ];
        let mut wet = [None; 3];
        liquids.read(&points, &mut wet);
        let depths = wet.map(|wet| wet.unwrap().depth);
        assert!(
            (depths[0] - 1.0).abs() < 1e-9,
            "the wave's, not the ocean's"
        );
        assert_eq!(depths[1], 2.0, "the ocean where no wave is");
        assert_eq!(depths[2], 0.5, "over the trough, in the still one");
        assert_eq!(liquids.at(points[0]), wet[0]);
        assert!(liquids.is_near(points[0], 0.1));
    }

    /// Half a metre up and one to the side, everywhere.
    struct Rise;

    impl Waves for Rise {
        fn highest(&self) -> f64 {
            0.5
        }

        fn read(&self, places: &[(DVec3, f64)], lifts: &mut [Lift]) {
            assert_eq!(places.len(), lifts.len());
            lifts.fill(Lift {
                height: 0.5,
                flow: DVec3::X,
            });
        }
    }

    #[test]
    fn waves_lift_the_water_they_are_on_and_no_other() {
        let pond = pool(DVec3::Y * 20.0, DQuat::IDENTITY, Surface::Flat(21.0));
        let mut liquids = Liquids {
            still: vec![OCEAN, pond],
            waves: vec![Swell {
                on: OCEAN,
                waves: Arc::new(Rise),
            }],
            ..Liquids::default()
        };
        let at = |liquids: &Liquids, y: f64| liquids.at(DVec3::Y * y).unwrap();
        assert_eq!(at(&liquids, 0.0).depth, 2.5);
        assert_eq!(at(&liquids, 0.0).flow, DVec3::X);
        let mut wet = [None; 2];
        let lifts = liquids.read_apart(&[DVec3::ZERO, DVec3::Y * 20.0], &mut wet);
        assert_eq!((wet[0].unwrap().depth, lifts[0].height), (2.0, 0.5));
        assert_eq!(lifts[1], Lift::default());
        assert_eq!(at(&liquids, 2.3).depth, 0.5 - (2.3 - 2.0), "in the crest");
        assert_eq!(at(&liquids, 20.0).depth, 1.0, "the pond has none");
        assert!(liquids.is_near(DVec3::Y * 2.9, 0.5) && !liquids.is_near(DVec3::Y * 3.1, 0.5));

        // A simulated sea has those of the pool that it took over, where it is about
        // as high.
        liquids.still.clear();
        for (height, lift) in [(2.0, 0.5), (3.5, 0.25), (-7.0, 0.0)] {
            liquids.live = vec![Arc::new(Taken::at(height))];
            let depth = at(&liquids, -8.0).depth - (height + 8.0);
            assert!((depth - lift).abs() < 1e-9, "{height}: {depth}");
        }
    }

    /// A pool that is simulated, and what stood in it last.
    struct Taken(Pool, std::sync::Mutex<Vec<Solid>>);

    impl Taken {
        fn at(height: f64) -> Self {
            let surface = Surface::Flat(height);
            Self(Pool { surface, ..OCEAN }, Default::default())
        }
    }

    impl LiveLiquid for Taken {
        fn is_near(&self, p: DVec3, reach: f64) -> bool {
            self.0.is_near(p, reach)
        }

        fn read(&self, points: &[DVec3], wet: &mut [Option<Wet>]) {
            for (p, wet) in points.iter().zip(wet) {
                *wet = self.0.at(*p);
            }
        }

        fn make_room(&self, solids: Vec<Solid>) {
            *self.1.lock().unwrap() = solids;
        }
    }

    #[test]
    fn a_boat_on_a_crest_stands_no_deeper_in_the_simulation() {
        let part = SolidPart {
            centre: DVec3::Y * 2.5,
            half: DVec3::ONE,
            volume: 4.0,
        };
        let taken = Taken::at(2.0);
        let mut liquids = Liquids::default();
        liquids.make_room(&taken, vec![vec![part]]);
        assert_eq!(taken.1.lock().unwrap()[0][0], part);
        liquids.waves.push(Swell {
            on: OCEAN,
            waves: Arc::new(Rise),
        });
        liquids.make_room(&taken, vec![vec![part], Vec::new()]);
        assert_eq!(taken.1.lock().unwrap()[0][0].centre, DVec3::Y * 2.0);
    }

    #[test]
    fn liquids_are_told_apart_by_name() {
        assert_ne!(Liquid::named("oil"), Liquid::named("brine"));
        assert_eq!(Liquid::named("brine"), Liquid::named("brine"));
    }

    #[test]
    fn what_is_near_is_never_missed() {
        let pool = pool(DVec3::ZERO, DQuat::from_rotation_y(0.7), Surface::Flat(1.0));
        let steps = || (-30..=30).map(|i| f64::from(i) * 0.5);
        for x in steps() {
            for y in steps() {
                let p = DVec3::new(x, y, 1.0);
                let wet = pool.at(p).is_some_and(|wet| wet.depth > 0.0);
                for to in [DVec3::X, DVec3::Y, DVec3::NEG_ONE.normalize()] {
                    assert!(!wet || pool.is_near(p + to * 1.9, 2.0), "{p}");
                }
            }
        }
        assert!(!pool.is_near(DVec3::Y * 9.0, 2.0));
        assert!(!pool.is_near(DVec3::X * 40.0, 2.0));
    }
}
