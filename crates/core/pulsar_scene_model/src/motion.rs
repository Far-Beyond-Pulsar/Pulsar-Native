//! Who may move an object.
//!
//! Moving an object is a promise-checked operation: an object authored as
//! `Static` must not be moved at runtime, because renderers cache what they
//! derived from it. The scene vocabulary does not know what makes an object
//! static: the crate that owns that component (the renderer's
//! `Movability`) registers a [`MotionGate`] that reads it. Transform
//! methods consult every registered gate before they write.
//!
//! A gate sees `(&World, Entity)` and answers `Ok(())` when it has nothing
//! against the move (including when the entity lacks its component: opting
//! in must never change results).
//!
//! And where it is being moved to: whoever wants to know that of an object
//! puts a [`Course`] on it, and whoever moves the object fills it in.
//!
//! An object that another machine moves is [`Mirrored`]: nobody moves it here.
//!
//! What walks where down is not down in the level (on a planet) has a
//! [`Stance`].

use glam::{DVec3, Quat, Vec3};
use pulsar_scenedb::{Entity, World};

/// A check run before an object's transform changes at runtime.
pub struct MotionGate {
    /// For the error message, e.g. `"Movability"`.
    pub name: &'static str,
    /// `Err(reason)` forbids the move.
    pub check: fn(&World, Entity) -> Result<(), String>,
}

inventory::collect!(MotionGate);

/// Whether `entity` may be moved right now: every registered
/// [`MotionGate`] must agree. Fails with the first gate's reason.
pub fn ensure_can_move(world: &World, entity: Entity) -> Result<(), String> {
    if entity == Entity::DANGLING || !world.is_alive(entity) {
        return Err(format!("{entity:?} is not alive"));
    }
    for gate in (crate::runtime::runtime().motion_gates)() {
        (gate.check)(world, entity)
            .map_err(|reason| format!("{} forbids moving {entity:?}: {reason}", gate.name))?;
    }
    Ok(())
}

/// Where whoever moves an object is taking it. An animation puts one on the
/// object to see where its body is about to go; nobody else pays for it.
///
/// Whoever moves the object says it every frame ([`Course::say`]), and the
/// first to say it in a frame is right: what sends a character along a path
/// runs before the character that walks it, and knows further ahead. The one
/// who put it there takes it ([`Course::heard`]) once a frame. When nobody
/// has said anything, nothing is known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Course {
    /// What it goes through next, nearest first, in the world. It stops at
    /// the last; with none it stops now.
    pub way: Vec<DVec3>,
    /// As fast as it goes, m/s, and how fast it gets there, m/s².
    pub speed: f32,
    pub acceleration: f32,
    /// Where it looks, when that is not where it goes.
    pub faces: Option<Vec3>,
    said: bool,
}

impl Course {
    /// Where it goes, from who moves it. `false`: someone who knows better
    /// has said it in this frame.
    pub fn say(
        &mut self,
        way: impl IntoIterator<Item = DVec3>,
        speed: f32,
        acceleration: f32,
        faces: Option<Vec3>,
    ) -> bool {
        if self.said {
            return false;
        }
        self.way.clear();
        self.way.extend(way);
        (self.speed, self.acceleration, self.faces) = (speed, acceleration, faces);
        self.said = true;
        true
    }

    pub fn is_said(&self) -> bool {
        self.said
    }

    /// Everyone who wanted to know this frame's knows it.
    pub fn heard(&mut self) {
        self.said = false;
    }
}

/// On a character that does not stand upright in the level: how it is turned
/// from there to where it stands. +Y goes to its up, and what is ahead stays
/// ahead as it walks around a planet. Whoever moves it says it. Whoever
/// decides where it looks and walks does so as if it stood level, then turns
/// that by this.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stance(pub Quat);

/// Objects from one up to the character that carries it, at most.
const ABOVE: usize = 16;

impl Stance {
    /// How `object` stands.
    pub fn of(world: &World, object: Entity) -> Quat {
        world
            .get::<Self>(object)
            .map_or(Quat::IDENTITY, |stance| stance.0)
    }

    /// How whoever carries `object` stands: itself, or the nearest above it.
    pub fn around(world: &World, object: Entity) -> Quat {
        let above = |&object: &Entity| world.get::<crate::Parent>(object).map(|parent| parent.0);
        std::iter::successors(Some(object), above)
            .take(ABOVE)
            .find_map(|object| world.get::<Self>(object))
            .map_or(Quat::IDENTITY, |stance| stance.0)
    }
}

/// How whoever moves an object says it holds itself, for what animates it: an
/// animation graph parameter can follow each of these. Whoever moves the object
/// puts it there and keeps it current.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Posture {
    pub crouching: bool,
    pub swimming: bool,
    /// Off the ground and not swimming: it jumps or falls.
    pub falling: bool,
}

impl Posture {
    /// Say on `object` how it holds itself now.
    pub fn say(self, world: &mut World, object: Entity) {
        if world.get::<Posture>(object) != Some(&self) {
            world.insert(object, self);
        }
    }
}

/// On an object that a server moves, on a player's machine: it is put where
/// the server has it. What would move it here (its controller, its script)
/// leaves it there, and what shows it can see how it goes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mirrored {
    /// Metres per second, as it is shown.
    pub velocity: [f32; 3],
    /// How fast what it stands in carries it (the inside of a ship), where
    /// whoever simulates it says so: that part of `velocity` is not its own.
    pub carried: [f32; 3],
    /// Whoever puts it does that as soon as its ground went on in a tick, so it
    /// is not to be taken along with that again.
    pub goes_along: bool,
}

/// On an object that a character controller walks: how far its animation has
/// taken it (root motion) that nothing has walked yet. What animates it does
/// not move it then. The controller takes this and walks it, so walls stop it.
/// For a character a player controls over a network
/// ([`Piloted`](crate::piloted::Piloted)), what makes its steps takes this into
/// them instead, so that both machines walk it and a correction plays it again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Drawn(Vec3);

/// The most that waits to be walked, metres: more is a teleport, and no
/// animation's.
const MOST_DRAWN: f32 = 5.0;

impl Drawn {
    /// The animation takes it `by` further, in the world's axes.
    pub fn add(&mut self, by: [f32; 3]) {
        let by = Vec3::from(by);
        if by.is_finite() {
            self.0 = (self.0 + by).clamp_length_max(MOST_DRAWN);
        }
    }

    /// What waits, which the caller walks now.
    pub fn take(&mut self) -> Vec3 {
        std::mem::take(&mut self.0)
    }
}

/// How long the velocity takes to get most of the way to a new one, seconds.
const STEADY: f32 = 0.05;
/// An object that goes further at once, in metres, was put there.
const A_JUMP: f32 = 3.0;

impl Mirrored {
    /// One that is put where its ground is in this tick.
    pub fn along() -> Self {
        Self {
            goes_along: true,
            ..Self::default()
        }
    }

    /// How fast it goes by itself. One that is not seen to go (it rests, or
    /// was just put somewhere) does not.
    pub fn own_velocity(&self) -> [f32; 3] {
        if self.velocity == [0.0; 3] {
            return self.velocity;
        }
        (Vec3::from(self.velocity) - Vec3::from(self.carried)).into()
    }

    /// It went `by` in `seconds`.
    pub fn moved(&mut self, by: [f32; 3], seconds: f32) {
        let by = Vec3::from(by);
        if seconds <= 0.0 {
            return;
        }
        if by.length() > A_JUMP {
            self.velocity = [0.0; 3];
            return;
        }
        let part = 1.0 - (-seconds / STEADY).exp();
        let velocity = Vec3::from(self.velocity).lerp(by / seconds, part);
        let rests = by == Vec3::ZERO && velocity.length() < 0.01;
        self.velocity = if rests { Vec3::ZERO } else { velocity }.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mirrored_object_is_seen_to_go_and_to_stop() {
        let mut mirrored = Mirrored::default();
        for frame in 0..30 {
            // The network brings it on every second frame.
            let by = if frame % 2 == 0 { 8.0 / 60.0 } else { 0.0 };
            mirrored.moved([by, 0.0, 0.0], 1.0 / 60.0);
        }
        let speed = mirrored.velocity[0];
        assert!((2.5..5.5).contains(&speed), "{speed}");
        mirrored.moved([50.0, 0.0, 0.0], 1.0 / 60.0);
        assert_eq!(mirrored.velocity, [0.0; 3]);
        mirrored.moved([0.1, 0.0, 0.0], 1.0 / 60.0);
        for _ in 0..60 {
            mirrored.moved([0.0; 3], 1.0 / 60.0);
        }
        assert_eq!(mirrored.velocity, [0.0; 3]);
    }

    #[test]
    fn what_carries_a_mirrored_object_is_not_its_own_speed() {
        let mut mirrored = Mirrored {
            velocity: [21.0, 0.0, 0.0],
            carried: [20.0, 0.0, 0.0],
            ..Mirrored::default()
        };
        assert_eq!(mirrored.own_velocity(), [1.0, 0.0, 0.0]);
        mirrored.velocity = [0.0; 3];
        assert_eq!(mirrored.own_velocity(), [0.0; 3]);
    }

    #[test]
    fn the_first_to_say_where_it_goes_is_right_until_it_was_heard() {
        let mut course = Course::default();
        assert!(!course.is_said());
        assert!(course.say([DVec3::X, DVec3::Z], 4.0, 8.0, None));
        assert!(!course.say([], 1.0, 1.0, Some(Vec3::X)));
        assert_eq!(course.way, [DVec3::X, DVec3::Z]);
        assert_eq!((course.speed, course.faces), (4.0, None));
        course.heard();
        assert!(!course.is_said() && course.say([], 1.0, 1.0, None));
        assert!(course.way.is_empty());
    }
}
