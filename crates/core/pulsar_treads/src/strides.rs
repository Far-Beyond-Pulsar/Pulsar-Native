//! Where the feet of something that walks come down, from how it goes.
//!
//! A foot is due each time it has walked its stride over the ground, left and
//! right in turn, and both when it lands. Whoever moves it says how far it went
//! by itself: what carries it, a lift or a planet that turns, does not make it
//! walk.

use glam::{DVec3, Vec3};
use pulsar_scenedb::Entity;

use crate::{Kind, Tread};

/// Metres a second of a walk: what a stride is authored for.
pub const WALK: f32 = 1.4;
/// Slower than this it does not walk: it is pushed, or turns.
pub const STANDS: f32 = 0.25;
/// Metres a second of a fall that is felt as it ends.
const FELL: f32 = 1.5;
/// What pulls it, m/s², where nobody says: a landing's force is told by it.
const PULL: f32 = 9.81;

/// How something walks: a person of 1.8 m. On an object it says so of that
/// object, to whoever moves it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Build {
    /// Metres from one step to the next in a walk.
    pub stride: f32,
    /// A foot's length and width, metres.
    pub foot: [f32; 2],
    /// Metres between the middles of the left and the right foot.
    pub apart: f32,
}

impl Default for Build {
    fn default() -> Self {
        Self {
            stride: 0.75,
            foot: [0.28, 0.1],
            apart: 0.2,
        }
    }
}

impl Build {
    /// Of something `height` metres tall that is built as a person is.
    pub fn of_height(height: f32) -> Self {
        let (person, share) = (Self::default(), height.max(0.05) / 1.8);
        Self {
            stride: person.stride * share,
            foot: person.foot.map(|side| side * share),
            apart: person.apart * share,
        }
    }

    /// Metres from one step to the next at `speed`: who runs takes longer
    /// ones, though not as much longer as they are faster.
    fn stride_at(&self, speed: f32) -> f32 {
        self.stride.max(0.02) * (speed / WALK).sqrt().clamp(0.6, 2.2)
    }
}

/// How it went since the last time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Went {
    /// Where the ground under its middle is, or its feet are.
    pub at: DVec3,
    /// Away from the ground, of unit length.
    pub up: Vec3,
    /// How far it went by itself, metres.
    pub by: Vec3,
    /// How long that took.
    pub seconds: f32,
    /// It is on the ground now.
    pub stands: bool,
}

/// A foot that came down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Down {
    /// 0: left, 1: right.
    pub foot: u16,
    pub at: DVec3,
    /// The way it goes, or went last.
    pub forward: Vec3,
    /// How fast it goes, or fell, m/s.
    pub speed: f32,
    /// How many times its weight the foot takes at most.
    pub weighs: f32,
    /// It came down from the air.
    pub lands: bool,
}

impl Down {
    /// The tread it is, of `who`, who weighs `weight` newtons and stands with
    /// `up` up.
    pub fn tread(&self, who: Entity, up: Vec3, build: &Build, weight: f32) -> Tread {
        Tread {
            who,
            part: self.foot,
            kind: Kind::Foot,
            at: self.at,
            went: Vec3::ZERO,
            up,
            forward: self.forward,
            size: build.foot,
            load: weight * self.weighs,
            slides: Vec3::ZERO,
            speed: self.speed,
            lands: self.lands,
        }
    }
}

/// How something that walks went so far.
#[derive(Clone, Copy, Debug)]
pub struct Strides {
    /// Metres since its last step.
    walked: f32,
    /// While it is in the air: how fast it fell, at most.
    falls: Option<f32>,
    next: u16,
    forward: Vec3,
}

impl Default for Strides {
    fn default() -> Self {
        Self {
            // The first step of a walk comes at once.
            walked: f32::INFINITY,
            falls: None,
            next: 0,
            forward: Vec3::ZERO,
        }
    }
}

/// How many times its weight a foot takes at `speed`: a little more than once
/// in a walk, two and a half times in a run (as force plates show for people).
fn weighs(speed: f32) -> f32 {
    (1.1 + (speed - WALK) * 0.39).clamp(1.0, 2.5)
}

impl Strides {
    /// It `went` on. `down` is told of each foot that came down.
    pub fn follow(&mut self, build: &Build, went: &Went, mut down: impl FnMut(Down)) {
        let Went {
            at,
            up,
            by,
            seconds,
            stands,
        } = *went;
        // Not a number, or no time: it was put there.
        if !by.is_finite() || !at.is_finite() || seconds.is_nan() || seconds <= 0.0 {
            *self = Self::default();
            return;
        }
        let along = by.reject_from_normalized(up);
        let speed = along.length() / seconds;
        if speed >= STANDS {
            self.forward = along / along.length();
        } else {
            // It may stand another way now, on a planet or in a ship.
            self.forward = self.forward.reject_from_normalized(up).normalize_or_zero();
        }
        if !stands {
            let falls = -by.dot(up) / seconds;
            self.falls = Some(self.falls.unwrap_or(0.0).max(falls));
            return;
        }
        let forward = if self.forward == Vec3::ZERO {
            up.any_orthonormal_vector()
        } else {
            self.forward
        };
        let left = up.cross(forward) * (build.apart * 0.5);
        let place = |foot: u16| at + (if foot == 0 { left } else { -left }).as_dvec3();
        if let Some(fell) = self.falls.take()
            && fell > FELL
        {
            self.walked = 0.0;
            // Legs that bend stop a fall in about a fifth of a second.
            let weighs = (1.0 + fell / (PULL * 0.2)) * 0.5;
            for foot in [0, 1] {
                down(Down {
                    foot,
                    at: place(foot),
                    forward,
                    speed: fell,
                    weighs,
                    lands: true,
                });
            }
            return;
        }
        if speed < STANDS {
            self.walked = f32::INFINITY;
            return;
        }
        self.walked += speed * seconds;
        let stride = build.stride_at(speed);
        if self.walked < stride {
            return;
        }
        // What it went too far belongs to the next one, or who runs at a low
        // frame rate takes fewer steps.
        self.walked = if self.walked.is_finite() {
            (self.walked - stride).min(stride)
        } else {
            0.0
        };
        let foot = self.next;
        self.next ^= 1;
        down(Down {
            foot,
            at: place(foot),
            forward,
            speed,
            weighs: weighs(speed),
            lands: false,
        });
    }

    /// It is in the air.
    pub fn falls(&self) -> bool {
        self.falls.is_some()
    }

    /// It was put somewhere else.
    pub fn put(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: f32 = 1.0 / 60.0;

    /// Walks at `velocity` for `seconds` with `up` up, from `at` on.
    fn walk(
        strides: &mut Strides,
        at: &mut DVec3,
        up: Vec3,
        velocity: Vec3,
        (seconds, tick): (f32, f32),
        stands: bool,
    ) -> Vec<Down> {
        let mut steps = Vec::new();
        for _ in 0..(seconds / tick).round() as u32 {
            let by = velocity * tick;
            *at += by.as_dvec3();
            let went = Went {
                at: *at,
                up,
                by,
                seconds: tick,
                stands,
            };
            strides.follow(&Build::default(), &went, |down| steps.push(down));
        }
        steps
    }

    #[test]
    fn a_walk_is_a_step_for_each_stride_left_and_right_in_turn() {
        let (mut strides, mut at) = (Strides::default(), DVec3::ZERO);
        let steps = walk(
            &mut strides,
            &mut at,
            Vec3::Y,
            Vec3::Z * WALK,
            (10.0, TICK),
            true,
        );
        // 14 m of 75 cm each, and the first at once.
        assert!((18..=20).contains(&steps.len()), "{}", steps.len());
        for (n, step) in steps.iter().enumerate() {
            assert_eq!(usize::from(step.foot), n % 2);
            assert_eq!(step.forward, Vec3::Z);
            // Left of where it goes is +X.
            let side = if step.foot == 0 { 0.1 } else { -0.1 };
            assert!((step.at.x - side).abs() < 1.0e-6, "{:?}", step.at);
            assert!((1.0..1.2).contains(&step.weighs));
        }
    }

    #[test]
    fn the_steps_do_not_depend_on_the_frame_rate() {
        let count = |tick| {
            let (mut strides, mut at) = (Strides::default(), DVec3::ZERO);
            walk(
                &mut strides,
                &mut at,
                Vec3::Y,
                Vec3::X * 6.0,
                (20.0, tick),
                true,
            )
            .len() as i32
        };
        let (often, seldom) = (count(1.0 / 240.0), count(1.0 / 20.0));
        assert!((often - seldom).abs() <= 1, "{often} {seldom}");
    }

    #[test]
    fn up_may_point_anywhere() {
        // The side of a planet: up is +X, and it walks down along -Y.
        let (mut strides, mut at) = (Strides::default(), DVec3::X * 6.371e6);
        let steps = walk(
            &mut strides,
            &mut at,
            Vec3::X,
            Vec3::NEG_Y * WALK,
            (3.0, TICK),
            true,
        );
        assert!(steps.len() >= 4);
        for step in steps {
            assert_eq!(step.forward, Vec3::NEG_Y);
            assert!((step.at.x - 6.371e6).abs() < 1.0e-3);
            assert!((step.at.z.abs() - 0.1).abs() < 1.0e-6);
            assert!(!step.lands);
        }
    }

    #[test]
    fn both_feet_come_down_after_a_fall_and_none_while_it_lasts() {
        let (mut strides, mut at) = (Strides::default(), DVec3::Y * 5.0);
        let falls = Vec3::NEG_Y * 6.0;
        assert!(walk(&mut strides, &mut at, Vec3::Y, falls, (0.5, TICK), false).is_empty());
        let steps = walk(
            &mut strides,
            &mut at,
            Vec3::Y,
            Vec3::ZERO,
            (0.5, TICK),
            true,
        );
        assert_eq!(steps.iter().map(|s| s.foot).collect::<Vec<_>>(), [0, 1]);
        for step in steps {
            assert!(
                step.lands && (step.speed - 6.0).abs() < 1.0e-3 && step.weighs > 1.5,
                "{step:?}"
            );
        }
        // Down a kerb is no fall.
        walk(
            &mut strides,
            &mut at,
            Vec3::Y,
            Vec3::NEG_Y,
            (0.1, TICK),
            false,
        );
        assert!(
            walk(
                &mut strides,
                &mut at,
                Vec3::Y,
                Vec3::ZERO,
                (0.5, TICK),
                true
            )
            .is_empty()
        );
    }

    #[test]
    fn who_stands_or_is_pushed_takes_no_steps() {
        let (mut strides, mut at) = (Strides::default(), DVec3::ZERO);
        let slow = Vec3::Z * 0.1;
        assert!(walk(&mut strides, &mut at, Vec3::Y, slow, (5.0, TICK), true).is_empty());
        // The first step of a walk comes at once.
        let first = walk(
            &mut strides,
            &mut at,
            Vec3::Y,
            Vec3::Z * WALK,
            (TICK, TICK),
            true,
        );
        assert_eq!(first.len(), 1);
    }

    #[test]
    fn a_place_that_is_not_a_number_starts_over() {
        let (mut strides, mut at) = (Strides::default(), DVec3::ZERO);
        let none = walk(&mut strides, &mut at, Vec3::Y, Vec3::NAN, (0.1, TICK), true);
        assert!(none.is_empty());
        let mut at = DVec3::ZERO;
        assert!(
            !walk(
                &mut strides,
                &mut at,
                Vec3::Y,
                Vec3::Z * 3.0,
                (0.1, TICK),
                true
            )
            .is_empty()
        );
    }
}
